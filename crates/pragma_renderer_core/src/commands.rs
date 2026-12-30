//! Scene and asset commands: the only way into the renderer (DECISIONS.md #11, #30).

use std::any::{Any, TypeId};
use std::fmt;

use crate::assets::AssetCommand;
use crate::{
    IdSpace, ImageData, MaterialDesc, MaterialId, MeshData, MeshId, ObjectId, RenderTextureDesc,
    TextureId,
};

type Append = fn(&mut (dyn Any + Send + Sync), Box<dyn Any + Send + Sync>) -> bool;

struct Queue {
    type_id: TypeId,
    type_name: &'static str,
    items: Box<dyn Any + Send + Sync>,
    len: fn(&(dyn Any + Send + Sync)) -> usize,
    clear: fn(&mut (dyn Any + Send + Sync)),
    append: Append,
}

fn append_vec<C: Send + Sync + 'static>(
    dst: &mut (dyn Any + Send + Sync),
    src: Box<dyn Any + Send + Sync>,
) -> bool {
    if let (Some(dst), Ok(mut src)) = (dst.downcast_mut::<Vec<C>>(), src.downcast::<Vec<C>>())
        && dst.try_reserve(src.len()).is_ok()
    {
        dst.append(&mut src);
        return true;
    }
    false
}

fn len_vec<C: Send + Sync + 'static>(items: &(dyn Any + Send + Sync)) -> usize {
    items.downcast_ref::<Vec<C>>().map_or(0, Vec::len)
}

fn clear_vec<C: Send + Sync + 'static>(items: &mut (dyn Any + Send + Sync)) {
    if let Some(items) = items.downcast_mut::<Vec<C>>() {
        items.clear();
    }
}

/// Commands of every kind, one queue per command type, each in recording order.
#[derive(Default)]
pub(crate) struct Queues {
    queues: Vec<Queue>,
}

impl fmt::Debug for Queues {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(
                self.queues
                    .iter()
                    .map(|q| (q.type_name, (q.len)(q.items.as_ref()))),
            )
            .finish()
    }
}

impl Queues {
    fn queue_mut<C: Send + Sync + 'static>(&mut self) -> Option<&mut Vec<C>> {
        let type_id = TypeId::of::<C>();
        let index = match self.queues.iter().position(|q| q.type_id == type_id) {
            Some(index) => index,
            None => {
                self.queues.try_reserve(1).ok()?;
                self.queues.push(Queue {
                    type_id,
                    type_name: std::any::type_name::<C>(),
                    items: Box::new(Vec::<C>::new()),
                    len: len_vec::<C>,
                    clear: clear_vec::<C>,
                    append: append_vec::<C>,
                });
                self.queues.len().checked_sub(1)?
            }
        };
        self.queues.get_mut(index)?.items.downcast_mut::<Vec<C>>()
    }

    /// Pushes all of `commands`, or none; `false` as [`push`](Self::push).
    pub(crate) fn extend<C: Send + Sync + 'static>(
        &mut self,
        commands: impl Iterator<Item = C>,
    ) -> bool {
        let Some(queue) = self.queue_mut::<C>() else {
            return false;
        };
        let before = queue.len();
        if queue.try_reserve(commands.size_hint().0).is_err() {
            return false;
        }
        for command in commands {
            if queue.try_reserve(1).is_err() {
                queue.truncate(before);
                return false;
            }
            queue.push(command);
        }
        true
    }

    /// Puts commands that were drained back before those that came since; `false` as [`push`](Self::push).
    pub(crate) fn put_back<C: Send + Sync + 'static>(&mut self, mut commands: Vec<C>) -> bool {
        let Some(queue) = self.queue_mut::<C>() else {
            return false;
        };
        if commands.try_reserve(queue.len()).is_err() {
            return false;
        }
        commands.append(queue);
        *queue = commands;
        true
    }

    /// Pushes `command`; returns `false` when the queue could not grow (out of memory).
    pub(crate) fn push<C: Send + Sync + 'static>(&mut self, command: C) -> bool {
        let Some(queue) = self.queue_mut::<C>() else {
            return false;
        };
        if queue.try_reserve(1).is_err() {
            return false;
        }
        queue.push(command);
        true
    }

    /// Moves every queue of `other` behind the matching one here. Returns how many commands found no memory.
    pub(crate) fn append(&mut self, other: Self) -> usize {
        let mut lost = 0usize;
        for queue in other.queues {
            let len = (queue.len)(queue.items.as_ref());
            let kept = match self.queues.iter_mut().find(|q| q.type_id == queue.type_id) {
                Some(mine) => (mine.append)(mine.items.as_mut(), queue.items),
                None => {
                    let room = self.queues.try_reserve(1).is_ok();
                    if room {
                        self.queues.push(queue);
                    }
                    room
                }
            };
            if !kept {
                lost = lost.saturating_add(len);
            }
        }
        lost
    }

    /// Drains the commands of type `C`, keeping the queue's memory.
    pub(crate) fn drain<C: Send + Sync + 'static>(&mut self) -> impl Iterator<Item = C> + '_ {
        let type_id = TypeId::of::<C>();
        self.queues
            .iter_mut()
            .find(|q| q.type_id == type_id)
            .and_then(|q| q.items.downcast_mut::<Vec<C>>())
            .map(|queue| queue.drain(..))
            .into_iter()
            .flatten()
    }

    /// Drops every command no feature drained, keeping the queues' memory; returns how many.
    pub(crate) fn clear(&mut self) -> usize {
        let len = self.len();
        for queue in &mut self.queues {
            (queue.clear)(queue.items.as_mut());
        }
        len
    }

    /// The number of commands of every type.
    pub(crate) fn len(&self) -> usize {
        self.queues
            .iter()
            .map(|q| (q.len)(q.items.as_ref()))
            .fold(0, usize::saturating_add)
    }
}

/// A batch of scene and asset commands: plain data, `Send` and `Sync`, filled on any thread and handed to
/// [`Renderer::apply`](crate::Renderer::apply) (DECISIONS.md #11, #30).
///
/// Ids are **reserved when a command is recorded**, so the caller holds a valid id at once — a
/// level loader creates meshes and the objects that use them in one batch, and the simulation of
/// frame N+1 fills a new batch while frame N renders (pipelined rendering). Commands are applied
/// at the next frame's extract stage, each kind in recording order.
///
/// The core records asset commands; features add their own command types (the 3D scene's
/// spawn / update / despawn of mesh instances, cameras and lights) with [`push`](Self::push),
/// usually behind an extension trait, and drain them in
/// [`RenderFeature::extract`](crate::RenderFeature::extract).
///
/// ```
/// use pragma_renderer_core::{IdSpace, ImageData, ImageFormat, MaterialDesc, SceneCommands};
///
/// let ids = IdSpace::new();
/// let mut commands = SceneCommands::new(&ids);
/// let texture = commands.add_texture(ImageData::new(ImageFormat::Rgba8UnormSrgb, 1, 1, vec![255; 4])?);
/// let material = commands.add_material(MaterialDesc {
///     base_color_texture: Some(texture),
///     ..MaterialDesc::default()
/// });
/// commands.remove_material(material);
/// assert_eq!(commands.len(), 3);
/// # Ok::<(), pragma_renderer_core::AssetError>(())
/// ```
pub struct SceneCommands {
    ids: IdSpace,
    queues: Queues,
    dropped: usize,
}

impl fmt::Debug for SceneCommands {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SceneCommands")
            .field("queues", &self.queues)
            .field("dropped", &self.dropped)
            .finish_non_exhaustive()
    }
}

impl SceneCommands {
    /// An empty batch reserving ids from `ids` — the renderer's
    /// ([`Renderer::ids`](crate::Renderer::ids)), or [`Renderer::commands`](crate::Renderer::commands)
    /// directly.
    #[must_use]
    pub fn new(ids: &IdSpace) -> Self {
        Self {
            ids: ids.clone(),
            queues: Queues::default(),
            dropped: 0,
        }
    }

    /// The id space this batch reserves from.
    #[must_use]
    pub const fn ids(&self) -> &IdSpace {
        &self.ids
    }

    /// Reserves an id of a feature's object kind.
    #[must_use]
    pub fn reserve<I: ObjectId>(&self) -> I {
        self.ids.reserve()
    }

    /// Records a feature's command. Commands of one type are applied in recording order.
    ///
    /// Commands are plain data and `Sync`, so a batch can be shared by reference between the
    /// systems that fill it (behind a lock) or inspected from another thread.
    pub fn push<C: Send + Sync + 'static>(&mut self, command: C) {
        if !self.queues.push(command) {
            self.dropped = self.dropped.saturating_add(1);
        }
    }

    /// Records many commands of a feature at once, as for plain data in bulk: all of them, or none if there is no
    /// memory. Returns whether they are recorded; if not, that counts as one that was [dropped](Self::dropped).
    ///
    /// ```
    /// use pragma_renderer_core::{IdSpace, SceneCommands};
    ///
    /// let mut commands = SceneCommands::new(&IdSpace::new());
    /// assert!(commands.extend((0..1000).map(|i| i as f32)));
    /// assert_eq!(commands.len(), 1000);
    /// ```
    pub fn extend<C: Send + Sync + 'static>(
        &mut self,
        commands: impl IntoIterator<Item = C>,
    ) -> bool {
        let done = self.queues.extend(commands.into_iter());
        if !done {
            self.dropped = self.dropped.saturating_add(1);
        }
        done
    }

    /// The number of recorded commands.
    #[must_use]
    pub fn len(&self) -> usize {
        self.queues.len()
    }

    /// Whether no command was recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Commands that were dropped because a queue could not grow (out of memory); reported
    /// when the batch is applied.
    #[must_use]
    pub const fn dropped(&self) -> usize {
        self.dropped
    }

    pub(crate) fn into_parts(self) -> (IdSpace, Queues, usize) {
        (self.ids, self.queues, self.dropped)
    }

    /// Reserves an ID and produces mesh data on the engine blocking pool.
    /// Pass [`crate::Renderer::ready_assets`] through [`crate::FrameInput::with_ready_assets`]
    /// after extraction. Up to 64 producers may be pending per renderer.
    #[must_use]
    pub fn add_mesh_async(
        &mut self,
        executor: &pragma_rhi::pragma_core::tasks::Executor,
        produce: impl FnOnce() -> Result<MeshData, crate::RenderError> + Send + 'static,
    ) -> MeshId {
        let id = self.ids.reserve();
        self.produce_mesh(id, false, executor, produce);
        id
    }

    /// Produces a replacement without displacing the last ready revision.
    pub fn replace_mesh_async(
        &mut self,
        id: MeshId,
        executor: &pragma_rhi::pragma_core::tasks::Executor,
        produce: impl FnOnce() -> Result<MeshData, crate::RenderError> + Send + 'static,
    ) {
        self.produce_mesh(id, true, executor, produce);
    }

    fn produce_mesh(
        &mut self,
        id: MeshId,
        replace: bool,
        executor: &pragma_rhi::pragma_core::tasks::Executor,
        produce: impl FnOnce() -> Result<MeshData, crate::RenderError> + Send + 'static,
    ) {
        let task = executor.unblock(move || {
            Ok(AssetCommand::ReplaceMesh(
                id,
                Box::new(produce()?.prepare_upload()?),
            ))
        });
        self.push(AssetCommand::Produce(
            crate::ReloadAsset::Mesh(id),
            replace,
            Box::new(std::sync::Mutex::new(task)),
        ));
    }

    /// Reserves an ID and produces texture data on the engine blocking pool.
    /// Pass [`crate::Renderer::ready_assets`] through [`crate::FrameInput::with_ready_assets`]
    /// after extraction. Up to 64 producers may be pending per renderer.
    #[must_use]
    pub fn add_texture_async(
        &mut self,
        executor: &pragma_rhi::pragma_core::tasks::Executor,
        produce: impl FnOnce() -> Result<ImageData, crate::RenderError> + Send + 'static,
    ) -> TextureId {
        let id = self.ids.reserve();
        self.produce_texture(id, false, executor, produce);
        id
    }

    /// Produces a replacement without displacing the last ready revision.
    pub fn replace_texture_async(
        &mut self,
        id: TextureId,
        executor: &pragma_rhi::pragma_core::tasks::Executor,
        produce: impl FnOnce() -> Result<ImageData, crate::RenderError> + Send + 'static,
    ) {
        self.produce_texture(id, true, executor, produce);
    }

    fn produce_texture(
        &mut self,
        id: TextureId,
        replace: bool,
        executor: &pragma_rhi::pragma_core::tasks::Executor,
        produce: impl FnOnce() -> Result<ImageData, crate::RenderError> + Send + 'static,
    ) {
        let task =
            executor.unblock(move || Ok(AssetCommand::ReplaceTexture(id, Box::new(produce()?))));
        self.push(AssetCommand::Produce(
            crate::ReloadAsset::Texture(id),
            replace,
            Box::new(std::sync::Mutex::new(task)),
        ));
    }

    /// Adds a mesh; it is uploaded at the next extract and drawn once ready.
    #[must_use = "the id is the only way to use the mesh"]
    pub fn add_mesh(&mut self, data: MeshData) -> MeshId {
        let id = self.ids.reserve();
        self.push(AssetCommand::Mesh(id, Box::new(data)));
        id
    }

    /// Replaces the data of `mesh` in place: the id stays, objects using it draw the new data
    /// from the frame it is ready (DECISIONS.md #30).
    pub fn replace_mesh(&mut self, mesh: MeshId, data: MeshData) {
        self.push(AssetCommand::ReplaceMesh(mesh, Box::new(data)));
    }

    /// Removes `mesh`; objects still using it are not drawn.
    pub fn remove_mesh(&mut self, mesh: MeshId) {
        self.push(AssetCommand::RemoveMesh(mesh));
    }

    /// Adds a texture.
    #[must_use = "the id is the only way to use the texture"]
    pub fn add_texture(&mut self, data: ImageData) -> TextureId {
        let id = self.ids.reserve();
        self.push(AssetCommand::Texture(id, Box::new(data)));
        id
    }

    /// Replaces the data of `texture` in place.
    pub fn replace_texture(&mut self, texture: TextureId, data: ImageData) {
        self.push(AssetCommand::ReplaceTexture(texture, Box::new(data)));
    }

    /// Adds a **render texture** (DECISIONS.md #57): a texture asset that views render into,
    /// e.g. an editor's viewport panel. A camera renders into it with
    /// [`RenderTarget::Texture`](crate::RenderTarget::Texture); the UI path draws it as
    /// `UiTexture::Asset(id)` and materials may sample it. Its pixels are those of the frame
    /// that last rendered views into it. Removed with [`remove_texture`](Self::remove_texture).
    ///
    /// ```
    /// use pragma_renderer_core::{IdSpace, RenderTextureDesc, SceneCommands};
    ///
    /// let mut commands = SceneCommands::new(&IdSpace::new());
    /// let viewport = commands.add_render_texture(RenderTextureDesc::new(640, 360));
    /// commands.resize_render_texture(viewport, 800, 450);
    /// commands.remove_texture(viewport);
    /// assert_eq!(commands.len(), 3);
    /// ```
    #[must_use = "the id is the only way to render into or use the texture"]
    pub fn add_render_texture(&mut self, desc: RenderTextureDesc) -> TextureId {
        let id = self.ids.reserve();
        self.push(AssetCommand::RenderTexture(id, desc));
        id
    }

    /// Resizes a render texture (a panel resized by the user). The GPU texture is re-created
    /// at the next extract and the old one destroyed once nothing uses it, so resizing every
    /// frame leaks nothing; bind groups over it see a new
    /// [`GpuTexture::revision`](crate::GpuTexture::revision). A zero size keeps the id without
    /// a GPU texture. On an image texture it turns it into a render texture.
    pub fn resize_render_texture(&mut self, texture: TextureId, width: u32, height: u32) {
        self.push(AssetCommand::ReplaceRenderTexture(
            texture,
            RenderTextureDesc::new(width, height),
        ));
    }

    /// Removes `texture`; materials still using it show the missing-texture fallback.
    pub fn remove_texture(&mut self, texture: TextureId) {
        self.push(AssetCommand::RemoveTexture(texture));
    }

    /// Adds a material.
    #[must_use = "the id is the only way to use the material"]
    pub fn add_material(&mut self, desc: MaterialDesc) -> MaterialId {
        let id = self.ids.reserve();
        self.push(AssetCommand::Material(id, desc));
        id
    }

    /// Replaces the parameters of `material` in place.
    pub fn replace_material(&mut self, material: MaterialId, desc: MaterialDesc) {
        self.push(AssetCommand::ReplaceMaterial(material, desc));
    }

    /// Removes `material`; objects still using it are not drawn.
    pub fn remove_material(&mut self, material: MaterialId) {
        self.push(AssetCommand::RemoveMaterial(material));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What cannot be kept is counted, and what was there stays.
    #[test]
    fn commands_without_memory_are_counted() {
        struct Big;
        let with = |count: usize| {
            let mut queues = Queues::default();
            assert!(queues.extend(std::iter::repeat_with(|| Big).take(count)));
            queues
        };
        let mut queues = with(2);
        assert_eq!(queues.append(with(3)), 0);
        assert_eq!(queues.len(), 5);
        // As when the allocator refuses.
        for queue in &mut queues.queues {
            queue.append = |_, _| false;
        }
        assert_eq!(queues.append(with(4)), 4);
        assert_eq!(queues.len(), 5);
    }
}
