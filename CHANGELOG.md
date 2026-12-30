# Changelog

The format is [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), versioning is [SemVer](https://semver.org/).

## [Unreleased]

### Added

- **A GPU that hangs, and uploads that are lost** (decisions #261 to #264), with `pragma_rhi` at `ac33a27`.
  - `RenderError::is_device_lost` is true for a GPU that hung, too, and `Renderer::recover` works after it. The limit for waits, 60 seconds by default, is `renderer.device_mut().set_wait_limit(..)`; a recovered device keeps it.
  - What was in uploads that the device lost is made again. `RenderWarning::UploadsLost`, `SkipReason::UploadsLost`, and `RenderError::UploadsLost` if it goes on. `RenderError::is_out_of_memory` is true if memory was the reason.
  - `Assets::nothing` and `Assets::one` for extensions: textures for a binding that has nothing to read.
  - Making room gives back the memory of the uploads, and a shader module that a thread checks is not checked twice.
- **Flexible and never silent** (decisions #245 to #260, the fixes before M6).
  - `Projection::Matrix` for a camera with a projection of its own, off centre or with a far plane, and `Projection::validate` (decision #258).
  - `GpuMesh::vertex_layout` and `GpuMesh::layout_of`: the vertex buffer of a pipeline for any mesh, compact or wide.
  - `Renderer::change_settings` starts from the settings that were given last, `RenderSettings::remove` gives a feature its defaults back, and `RenderSettings` has `Clone` and `PartialEq` (decision #248).
  - `WorkSettings::texels_per_frame`: how much work that is done once a frame takes on, 32 million texels by default. `FrameCounters::work` says what is still to come. For extensions `PrepareContext::{take_work, add_work, work_left}` (decision #254).
  - `Renderer::pending_pipelines` names each pipeline that is not there and its stage, `PrewarmProgress::cold` counts those that nobody began, and `RenderWarning::PipelinesStalled` tells when none comes any more (decision #252).
  - New warnings: `SettingsUnread`, `RecordingEnded`, `SettingNeeds::Range` and `SettingNeeds::Identity`. `ContentSkipped` also names cameras and layers without a target, shadows without room, and a sun, sky or ground that is not finite (decision #257).
  - `IdTable::admits`, `RenderResolution::within_limits`, `ExtractContext::{is_active, skipped}` and `PrepareContext::has_target` for extensions.
- **Shadows of 2D lights** (decisions #206, #209). A program in which no light asks for them keeps its pictures and picks byte for byte.
  - `shadows: Some(Shadow2d { .. })` of `PointLight2d`, `SpotLight2d` and `DirectionalLight2d`, soft with the size of the lamp. `casts_shadow` of sprites, tile maps, texts, shapes and panels, and `Scene2dCommands::spawn_occluder_2d` with a `Polygon2d` for what is not seen, stop the light.
  - They are made when something moves and kept until then; a pixel reads one texel for a lamp. `Shadow2dSettings` bounds the lights, the rays of each, and the textures. `FrameCounters::shadows` counts what is drawn. `frame_budget --scene walls8shade` and its neighbors measure it. [Numbers](docs/roadmap.md#m5g--shadows-in-2d-and-presets).
- **Levels of quality** (decision #207): `Renderer::quality_settings(QualityLevel::{Low, Medium, High, Ultra})` gives settings to change and to apply. They turn on nothing that is a matter of the scene, and programs that ask for none keep their defaults. `Medium` draws two thirds of each side and smooths over time (decision #210). Extensions join with `RenderFeature::quality`.
- **Settings change without a stall** (decision #207): with `Renderer::set_executor`, frames go on with the old settings until the pipelines of the new ones are there. `FrameReport::settings`, `Renderer::{settings, coming_settings, compiling_pipelines}`, `FrameCounters::pipeline_stalls`. For extensions `PrepareContext::{coming_settings, hold_settings, start_pipelines, finish_now, executor}`.
- `Renderer::fitting_quality(level)`: the best level that the memory of the device has room for, before anything of it is made (decision #230). `RenderFeature::memory_change` for extensions.
- For extensions: a pass that calls `RasterPass::read_depth` may sample the same depth, each fragment its own texel (decision #231).
- `Renderer::prewarm` reaches what scenes with shadows, surroundings, skies, probes, holes, glass, shapes and impostors begin with: it is registered at the start (decision #208).
- `RenderError::is_out_of_memory` and `FrameReport::is_out_of_memory`, to go to a lower level. Before they say so the renderer has made room and tried once more (decision #213): `FrameReport::makes_room`, `SkipReason::MakesRoom`, and `RenderFeature::make_room` for extensions.
- **Many and moving things** (decisions #203 to #205). A program that uses none of it keeps its pictures and picks byte for byte.
  - `Scene3dCommands::{spawn_group, update_group, set_group_instances, truncate_group, despawn_group}` with an `InstanceGroup` and `GroupInstance`s: one mesh and material at up to hundreds of thousands of places, each with a transform, a color, a number for own shaders and an object id. Ranges are replaced; culling, levels of detail, shadows, picks, motion and spatial frames are as for other objects. `Scene3d::group_counts`, `VisibleInView::group_instances`.
  - `MeshData::with_impostor(pixels)`: the last level of detail is a picture that the renderer takes itself from many sides, lit and casting shadows as the mesh does. `ImpostorSettings` bounds its memory and the work in a frame; `FrameCounters::impostors` says what is there. For things that are small and many: some 24 pixels are a good size to begin at.
  - `MeshData::with_morphs` with `MorphTarget`s and `Scene3dCommands::set_morph_weights`: shapes that a mesh takes in part, written by a compute pass for the levels of detail that are drawn, also with joints, and followed by `AntiAliasing::Temporal`.
  - `F` in the window has a field and faces; `frame_budget --scene groups`, `faces` and `impostors` measure them. [Numbers](docs/roadmap.md#m5f--many-and-moving-things).
- For extensions: `PrepareContext::register_compute_pipeline` and `require_compute_pipelines`: compute pipelines in the cache of the renderer, prewarmed and made again with it (decision #202). In shaders `object_tint` and `object_variation`; `SCENE_DATA_VERSION` is 5.
- **Finer materials and places** (decisions #198 to #200). A program that sets none of this keeps its pictures and picks byte for byte.
  - `PbrTier::High`: rough metal keeps the light that goes from bump to bump, and mirrored light is hidden where occlusion and normal maps hide it. In the light of surroundings or of a probe; elsewhere it is `Medium`.
  - `MaterialDesc::layers` with `MaterialLayers`: clear coat, anisotropy and sheen, as in the extensions of glTF 2.0. Shown by `High`; the other tiers draw the material without.
  - `Scene3dCommands::{spawn_probe, update_probe, despawn_probe, capture_probe}` with a `ReflectionProbe`: a box in which surfaces mirror and are lit by what is around them there. It is made while the program runs, a part in each frame, once or again and again (`ProbeRefresh`), and comes and goes softly.
    `ProbeSettings` has the size, the number and the time of a fade. It needs a device with `DeviceFeatures::CUBE_ARRAY_TEXTURES`, which `DeviceRequirements::renderer` asks for where there is one; without, the scene has the light around it and each frame says so.
  - `SpotLight::pattern` with a `LightPattern`: a texture along the cone, as a slide, stained glass or blinds. `PatternSettings` has the size and the number.
  - `R` in the window has two rooms with all of it; `frame_budget --scene rooms` measures it, also with `--tier high`. [Numbers](docs/roadmap.md#m5e--finer-materials-and-places).
- For extensions: `PrepareContext::add_capture`, `ViewDesc::is_capture` and `RenderFeature::in_captures`, for views that a feature draws for itself; `SceneLayouts::{scene_with_patterns, scene_with_probes}`; twelve `MaterialVariant`s and the definitions `TIER_HIGH`, `PATTERNS` and `PROBES`.
  [How](docs/extensions.md#holes-transparency-shadows-and-surroundings-of-a-type).
- **The night sky** (decisions #192 to #196): `Environment::night` with a `NightSky`: stars with their true light and color, a Milky Way, and a moon with phases, whose light is in the air and on the scene and casts shadows when the Sun is gone. None by default; a program without it keeps its pictures and picks byte for byte and its GPU times.
  - `Heavens::at(SkyPlace, SkyTime)`: where the Sun, the Moon and the stars are, by latitude, longitude, date and time. The time comes from the program, never from the system.
  - `StarCatalogue`, a small file of stars that a program gives with `Scene3dCommands::set_stars`; `tools/stars.py` makes one from the Bright Star Catalogue. Without one there are 9,000 generated stars. `generated_milky_way` makes a map for `MilkyWay`. The repository has no data of others.
  - `E` in the window has a night of a minute, and `--stars` takes a catalogue; `frame_budget --scene moonlight` measures it.
- **Smooth and calm edges** (decisions #184 to #186 and #201): the feature `post::Smooth`, listed after `Upscale`. A program that sets none of this and of the next two keeps its pictures and picks byte for byte.
  - `AntiAliasing::Temporal` gathers the frames of a camera, also from a scene with a smaller resolution, and follows what moves and what joints move. `Camera::cuts` begins anew. `TemporalSettings` says how calm and how quick.
  - It is a setting for all cameras, or `Camera::anti_aliasing` for one. A view without an identity, and one on a device with fewer than three color attachments, has no smooth edges then; `QualityStates` and `ViewDesc::anti_aliasing` say so.
  - FXAA was in it for a while and went again before a release (decision #201): on the GTX 650 it took more time than four samples in three of four scenes. `AntiAliasing::Msaa4` is for sharp edges in one picture.
  - Picks, outlines and object ids do not shake.
- **Shadows of glass** (decision #188): `MaterialDesc::pattern_shadow` for `AlphaMode::Blend`, off by default: as dense as the surface is opaque.
- **Four qualities in the examples** (decision #191): `Q` and `--quality` in the window, `--quality` in `frame_budget`, from the settings that the library has. The window shows the memory in use, and its day has a night.
- **Screenshots** of windows and offscreen surfaces with tone curve and UI (decision #189): `Renderer::screenshot`, `poll_screenshot`, `Screenshot`. No frame waits.
- For extensions: the slots `SceneMotion`, with `SCENE_MOTION_FORMAT`, and `LastExposure`; `BuildStage::{AfterScene, ObjectIds}`; `RenderFeature::smooths`; `PrepareContext::{last_view, keep_frame_poses, last_frame_pose, frame_poses_moved}`;
  `ViewDesc::{with_anti_aliasing, anti_aliasing, is_temporal, jitter, clip_from_relative}`; in shaders `view.texture_bias`. [How](docs/extensions.md#quality-samples-and-resolution).
- `window` has the ways to smooth edges with `M` and saves a picture with `V`; `frame_budget` measures with `--smooth temporal` and prints each pass with `--passes`. [Numbers](docs/roadmap.md#m5d--steady-pictures).
- **The sky of an atmosphere** (decisions #177 to #179). A program that sets none of this and of the next keeps its pictures and picks byte for byte and its GPU times.
  - `Environment::atmosphere` with an `Atmosphere`: the sky, the color of the sun by its height and the haze of what is far away, from what the air is made of. The directional light is then the sun above the air, `Atmosphere::SUN`;
    `Atmosphere::sunlight` says what arrives. `aerial_perspective` is how much air is between the camera and what it sees.
  - `Surroundings::Sky` mirrors this sky. When the sun moves, reflections and ambient light are made in parts over several frames and blended in, `SurroundingsSettings::blend_frames`, also without an atmosphere.
- **The eye and the lens** (decisions #180 to #182): the feature `post::Develop`, listed after those that draw the scene.
  - `Exposure::Auto` with `AutoExposure`: the exposure follows the light in two layers and protects highlights. A picture gets darker with the light, from noon to a night that can still be read, by `AutoExposure::curve`, an `ExposureCurve` (decision #190); `ExposureCurve::FULL` makes up for all of the light. It is the same in every replay. `Camera::cuts` goes up when the camera jumped, and it starts anew.
  - `LocalExposureSettings` brings dark and bright places of a picture nearer to each other; `BloomSettings` lets bright things glow. Both are off by default.
- For extensions: `ViewDesc::{with_auto_exposure, auto_exposure, with_identity, identity}`; the slots `ViewExposure`, `SceneBloom` and `SurroundingLight`, with which another feature can take the place of `Develop`. [How](docs/extensions.md#exposure-bloom-and-what-is-remembered).
- `window` shows the sky of an atmosphere with the key `E` and the eye with `B`; `frame_budget` measures with `--air none|still|moving` and `--develop exposure,bloom,local`. [Numbers](docs/roadmap.md#m5c--sky-and-exposure).
- **Light of the surroundings** (decision #172), so that metal mirrors what is around it. A program that sets none of this and the next two keeps its pictures and picks byte for byte and its GPU times.
  - `Environment::surroundings`: `Surroundings::Sky`, or `Surroundings::Image` with a `SurroundingsImage`: an equirectangular texture, its turn and its brightness. The renderer makes reflections for each roughness and the diffuse light
    on the GPU, only when something changed. The image is also the background where a camera shows the sky.
  - `SurroundingsSettings`: on or off, the size of the reflections, and how many directions they are made of. `PbrTier::Low` takes only two colors from them.
- **Light of the ground** (decision #173): `Environment::ground`, a color, lights what faces down as the sky and the sun light the ground.
- **Ambient occlusion** (decision #174): the feature `d3::AmbientOcclusion`, for a scene made `with_lighting_inputs`, on with `AmbientOcclusionSettings`: quality, radius and power. It darkens ambient light and reflections where things are near each other.
- `DebugView::{Albedo, Roughness, Metallic, MipLevel}` (decision #175).
- `window` shows the surroundings with the key `E`; `frame_budget` measures with `--around none|sky|image` and `--occlusion off|low|medium|high`. [Numbers](docs/roadmap.md#m5b--light-of-the-surroundings).
- For extensions: the slot `SceneNormals`, with `SCENE_NORMALS_FORMAT` and the shader module `pragma.normals`; `RenderGraphBuilder::remove_slot`; `SceneGeometry::{SURROUNDINGS, NORMALS}`, `GeometryPass::{surroundings, normals}`,
  `SceneLayouts::scene_with_surroundings`; `MaterialVariant`s and the definition `SURROUNDINGS`. [How](docs/extensions.md#holes-transparency-shadows-and-surroundings-of-a-type).
- **Shadows** of the sun, of point and of spot lights (decisions #170 and #171). A program in which no light asks for them keeps its pictures and picks byte for byte and its GPU times.
  - `DirectionalLight::shadows: bool`; `PointLight::shadows` and `SpotLight::shadows: Option<f32>`, how much it matters. `MeshInstance::{cast_shadows, receive_shadows}`, both on by default.
  - `ShadowSettings`: one atlas for all lights, up to four cascades for each camera, up to 64 lamps, and how many tiles are drawn in a frame. Only tiles in which something changed are drawn again.
    When lights change places, shadows fade.
  - `MeshInstance::is_static`: what such objects cast is kept while others move.
  - `DebugView::Shadows` and `DebugView::ShadowAtlas`; `FrameCounters::shadows`; profile scope `shadows`.
  - `window` shows them with the key `H`, `frame_budget` measures with `--shadows none|all|still` and the scene `court`. [Numbers](docs/roadmap.md#m5a--shadows-and-transparency).
- **Holes and transparency** (decision #169): `MaterialDesc::alpha` with `AlphaMode::{Opaque, Mask, Blend}`, for the built-in material, maps and all material types. Leaves and fences have holes in every pass,
  also in shadows and picks; glass is drawn after the opaque scene, sorted, in the same light. A program with opaque materials keeps its pictures byte for byte.
- For extensions: `BuildStage::Transparent`; `RenderFeature::build_frame` with `PrepareContext::write_view` and `PassContext::view_bind_group_at` for passes that belong to no view;
  `PrepareContext::submitted_frames`; `SceneGeometry::SHADOWS`, `GeometryPass::shadows` and `SceneLayouts::scene_with_shadows`; `MaterialVariant::{Alpha, Shadows, …}` and the definitions `ALPHA` and
  `SHADOWS`; in shaders `sun_light(surface, pixel)`, `lights_at(surface, pixel)`, `material_alpha`, `alpha_cutoff`. [How](docs/extensions.md#holes-transparency-shadows-and-surroundings-of-a-type).
  Shadows do not fall on types without the new variants.
- **Sprites, 2D cameras, and 2D with 3D** (decisions #144 to #153): the feature `d2::Scene2d`. A program that does not list it keeps its pictures byte for byte.
  - `Scene2dCommands` on `SceneCommands`: `spawn_sprite`, `update_sprite`, `set_sprite_transform`, `despawn_sprite`; `draw_sprite` for one frame; `spawn_camera_2d` and its like; `set_layer`.
  - `SpriteAtlas`: numbered and named rectangles that never bleed. Rectangles on multiples of 8 or 16, or padding with repeated borders, give more mip levels. `premultiply` for textures with alpha.
  - `SpriteBlend::{Alpha, Additive, Multiply, Opaque}`; order by `Layer`, then z or y, then spawning, the same in all views.
  - `Camera2d`: size in units or pixels for each unit, zoom, rotation, viewport, several for each target; `PixelPerfect` with bars or cut.
    One that sees nothing, or whose picture is larger than a texture may be, is left out with a warning, as is a layer whose luminance is negative or not finite.
  - World layers, in nits before the tone curve, in 2D and in 3D views, with or without a depth test; overlay layers over the finished picture; the UI on top. Picks and outlines work for sprites.
  - Still sprites cost nothing on the CPU: 5 microseconds for the feature with 1,000 or 100,000 of them. [Numbers](docs/roadmap.md#m4a--sprites-2d-cameras-and-composition).
- For extensions: `ViewDesc::{with_overlay, is_overlay, with_layers, layers, pixels_on}`, `PrepareContext::may_have_object_ids`, `Assets::missing_texture`, `ResidentBuffer::with_usage`, the counters `sprites` and
  `culled_sprites`. [How](docs/extensions.md#2d-views-layers-and-passes).
- **Tile maps, 9-slice, text and shapes** (decisions #156 to #161), in the same layers, order, blend modes, cameras and picks as sprites. `spawn_sprite`, `update_sprite` and `draw_sprite` take any of them.
  - `TileMap`: up to 8,192 by 8,192 tiles that stay on the GPU, flips and quarter turns, animated tiles, no seams at any zoom. `set_tiles` changes some of them and sends only those; `TileMap::tile_at` says which tile is at a place.
  - `NineSlice`: panels and frames with borders in texels, edges stretched or repeated.
  - `Text`: glyphs from an atlas of coverage, distances (MSDF, MTSDF) or pictures, with `TextOutline` and `TextShadow`. Layout stays with who has the font. `UiTexture::AssetCoverage` shares such an atlas with the UI.
  - `Shape`: circle, ring, rounded rectangle, line, arc, pie and triangle, with border and soft edge, smooth at every scale.
  - `Renderer::prewarm` makes the pipelines of sprites and all of these ahead of time.
  - [Numbers](docs/roadmap.md#m4b--tile-maps-text-and-shapes). `window` shows them with the key `8`.
- **Light in 2D** (decisions #162 to #168). A program without 2D lights keeps its pictures and picks byte for byte.
  - `Light2d::{Global, Directional, Point, Spot}` with `spawn_light_2d`, `update_light_2d` and `despawn_light_2d`: hundreds in a view, at most 64 for a tile of it by default (`Light2dSettings`). They light every world layer in views of 2D
    cameras that shares one of their `light_layers`; as soon as there is one for a layer, the layer is black where none reaches.
  - `Sprite::{normal_map, emission, emission_map, unlit}` for sprites, 9-slices and tile maps; text and shapes are lit flat and have emission. `Additive` and `Multiply` stay as they are.
  - `LayerDesc::scene_lights`: world sprites in 3D views in the light of the sun, the sky and the lamps of the 3D scene.
  - Pixel-perfect pictures have one light for each of their pixels.
  - `Scene2d::with_prewarmed_lights` for the pipelines ahead of time.
  - `window` shows it with the keys `9` and `0`. [Numbers](docs/roadmap.md#m4c--light-in-2d).
- For extensions: `pragma_renderer_core::clusters`, the assignment of lights to clusters, and in it `SceneLights`, the lights of 3D views for features that ask; `ExtractContext::table`.
- For extensions: `BindLayouts::draw_data` and `PassContext::draw_data_bind_group`, a group 3 without the resident objects, for shaders that need the storage buffers themselves; `PrepareContext::register_pipeline`, for a format that is known only in a frame.
- Many moving sprites take less time (decision #155): 15 % less for 1,000, 30 % for 10,000, 40 to 57 % for 100,000. For extensions: `ResidentBuffer::parts` and `PrepareContext::places`, to work on resident data from many tasks.
- `window`: a world of sprites and a composition by key, and `--target-ms` for the dynamic scale (decision #154).
- **Color from kelvins** (decision #138): `LinearRgba::black_body` for lamps and candles, `LinearRgba::daylight` for the Sun and the sky, and `LinearRgba::luminance`. Both
  colors have a luminance of 1, so a lamp keeps its lumens at every temperature. `pragma.component-editor`: a slider in kelvins beside the color of a light, 1,000 to 15,000.
- **[Light reference](docs/light-reference.md)** (decision #140): lux, lumens, nits and kelvins of real lights and places, with sources, and four scenes that use them. A chart with 24 patches (#139)
  and gray cards check in nits what arrives in the picture.
- **[An example with a window](examples/README.md)** (decision #141): resize, minimize, a lost device, tone curve, exposure, tier, samples and scale by key, dynamic resolution from real frame times,
  and `--frames` to run it all without a hand. It has a workspace and a lock file of its own.
- Profile scopes `wait` and `present`: with `acquire`, all that `render` waits for. What is left of `frame` is what `DynamicResolution::update` takes as the time of the CPU.
- **Quality against speed for each 3D view** (decisions #128 to #137), all off by default. A program that sets none of it keeps its pictures byte for byte and its pipelines.
  - `PbrTier::Low`: cheaper highlights, which are weaker where light and eye are flat on a surface, and at most 16 lights for each cluster. `Camera::tier`, or `PbrSettings` for all.
  - `AntiAliasing::Msaa4`: four samples for the 3D scene, smooth also at edges against lamps. `Camera::anti_aliasing`, or as a setting. `Msaa2` becomes off until `pragma_rhi` has two samples.
  - `RenderResolution`: the scene with fewer pixels, a part, a fixed size or a scale that changes with every frame. UI, 2D, lines and outlines keep all of theirs. `Camera::resolution`, or as a setting.
  - `Upscale` in `pragma_renderer_post`: brings such a scene to full size along its edges and sharpens it. Without this feature it is filtered.
  - `DynamicResolution` finds the scale from the times of the frames; `FrameInput::with_resolution_scale` hands it on, and a recording has it.
  - A change never stops a frame: `QualityStates` says how far the pipelines of a mode are, `PbrSettings::prepare` makes them on a loading screen.
- For extensions: `BuildStage::Upscale`, `RenderFeature::multisampled`, `SceneGeometry::MULTISAMPLED`, `RasterPass::full_size`, `ViewDesc::{samples, scene_size, sample_color}`,
  and `sample_color` in `pragma.view`. [How](docs/extensions.md#quality-samples-and-resolution).
- **Material types change while the program runs** (decisions #122 to #125): `Scene3dCommands::add_material_type`, `replace_material_type` and
  `remove_material_type` take a `MaterialProgram` from SPIR-V, from a package or, with the feature `hot-reload`, from Slang text. The version that works
  draws until the new one is ready and stays if it fails. `MaterialTypeStates` says what draws, and errors have file, line and column.
  [How](docs/extensions.md#types-that-come-and-go). A scene that uses none keeps its pictures byte for byte.
- `samples/soft_materials`: skin, wax and leaves (decision #126), and the example `soft` of the gallery, which changes them while it runs.
- For features with shaders of their own: `PrepareContext::request_pipeline`, `runtime_pipeline` and `release_pipeline`, `ShaderCode`, `ShaderLibrary::code`,
  `retire_pipeline`, and with `hot-reload` `compile_shader`, `take_shader` and `cancel_shader`.
- `ShaderError::Compile` has `messages`: what the compiler said, one by one.

### Changed

- **Breaking:** `RenderSettings::set` and `change` ask for `Clone + PartialEq` of a feature's settings (decision #248).
- **Breaking:** `PrewarmProgress` is `#[non_exhaustive]` and has `cold`.
- **Breaking:** two features of one name are refused when the renderer is made or gets the second one (decision #257).
- **Breaking:** `IdTable::insert` refuses ids that were removed or are older than what their slot had (decision #246).
- A quarantined feature still takes its commands: `RenderFeature::extract` runs, `prepare` does not (decision #245). `retry_feature` calls `init` only where that did not succeed on this device yet (decision #253).
- After a change of settings, `recover` or `make_room` the shadow maps, the surroundings and the shadows of 2D lamps come over some frames instead of in one (decision #254). The picture stays whole meanwhile and becomes the same.
- A recording that reaches its limit ends with a warning and keeps its frames; `render` goes on.
- A world has no limit of 65,536 cells any more (decision #255).
- **Lamps and their shadows take less time, and so does ambient occlusion** (decisions #217 to #221, #223 to #226, #228). Pictures with them differ by one step of 8 bits at most, but for a pixel here and there. Those of the sun are sharper in places, up to 179 steps at an edge: a finer cascade reaches farther than before. `FrameCounters::shadows` has `moved_on`: cascades that took along what they had.
  - Shadow maps find out by themselves what stands still, and draw only what moves. That needs a second shadow atlas, 64 MB at 4096 texels; it comes only if a quarter of the memory stays free, and goes when that falls to an eighth (decision #233). `is_static` still helps from the first frame on, and keeps the atlas once it is there.
  - The first 256 lights of a view are in its uniform block. `SCENE_DATA_VERSION` is 6: build shader packages of extensions again with `tools/shaders.py build`; their sources stay as they are.
  - `Renderer::fitting_quality` and the cache of shadows leave memory to other programs (decision #236): `spare_memory`. A card of 1 GB gets `High`, not `Ultra`, in a window of 1920 by 1080.
  - `ShadowSettings::wide_lamps`, on in `High` and `Ultra`: softer edges close to a lamp (decisions #235, #238).
  - `ShadowSettings::soft_sun`, off in every level: shadows of the sun that get softer with the distance of what casts them, for views with `AntiAliasing::Temporal` above the tier `Low` (decision #240). `O` in the window, `frame_budget --soft-sun`.
- `RenderWarning::SettingIgnored` with `SettingNeeds`: a chosen setting that does nothing for a camera is said once, with what is missing (decision #242). `PrepareContext::setting_ignored` for extensions.
  - `DeviceRequirements::minimum` asks for uniform buffers of 16 KiB, which every Vulkan device has.
  - In shaders `view.size`, and `to_whole` and `pixel_at` of `pragma.numbers`: whole numbers without the cost of a conversion (decision #220).
  - In shaders `local_lights(surface, pixel, before)`, for those that know the other light of the surface: shadows of lamps that nobody can see next to it are not looked up.
- **Shader modules are checked on other threads** (decision #229), so no frame waits 5 to 15 ms for one while settings, a new material type or a hot reload are on their way. `Renderer::compiling_pipelines` counts the pipelines of material types too.
- **Many and moving things, for those who do not use them yet.** To move:
  - Own implementations of `Scene3dCommands` need the new methods. Matches of `AssetError` need the errors of morph targets and groups.
  - The last word of an object's slot, which was free, has the look of an instance. Build shader packages of extensions again with `tools/shaders.py build`; their sources stay as they are.
  - A level that `VisibleInView::level` gives may be one more than the mesh has in `GpuMesh::lods`: it is then a picture. That is only so for meshes with `with_impostor`.
  - `pragma.engine`: a component for `InstanceGroup`, for scattered things and tiles of a level; `with_impostor(24.0)` for what stands far away in tens of thousands and has 64 triangles or more in its last level; weights of morph targets beside the joint palette.
  - `pragma.component-assets`: morph targets of glTF 2.0 become `MeshData::with_morphs`, sparse where they are; `EXT_mesh_gpu_instancing` becomes an `InstanceGroup`.
- **A night in which the sky moves takes less time** (decision #197): what is made of the light of the Sun and the Moon is made anew only when it is seen.
- For extensions: `TransferPass::record` gives a `CopyPass` of `pragma_rhi` and no longer a `CommandEncoder` (decision #227). Its copies are called as before, and have a time beside the other passes.
- `pragma_rhi` is pinned to `e7c6ad5`, on top of its pull request 18, which makes shaders cheaper (decisions #222, #227, #237). Programs that name a revision of it take the same one.
- Small textures of the graph that are not in use wait for 240 frames and not for 8 before they are freed, at most eight of them.
- **Finer materials and places, for those who do not use them yet.** To move:
  - New fields: `MaterialDesc::layers`, `SpotLight::pattern`. End literals with `..Default::default()`.
  - Modules of the 3D path have changed: build shader packages of extensions again with `tools/shaders.py build`; their sources stay as they are. `SCENE_DATA_VERSION` stays 4.
  - Who makes the device for the renderer itself and wants reflection probes: ask for `CUBE_ARRAY_TEXTURES`, 16 sampled textures, 7 uniform and 7 storage buffers for a stage and 18 bindings in a group.
  - `pragma.engine`: components for `ReflectionProbe` and for the pattern of a spot light; a probe for each room, `outside: 0.0` where there are no windows, `capture_probe` when a door opens or a lamp is switched.
  - `pragma.component-assets`: `KHR_materials_clearcoat`, `KHR_materials_anisotropy` and `KHR_materials_sheen` become `MaterialDesc::layers`, without their textures.
- **Automatic exposure, local exposure and bloom take less time, and a program that uses none of them starts sooner** (decision #183). Pictures with them differ by at most one step of 8 bits.
- **Smooth edges, for those who do not use them yet.** To move:
  - `MaterialDesc` has the field `pattern_shadow`; end literals with `..Default::default()`.
  - Modules of the renderer have changed: build shader packages of extensions again with `tools/shaders.py build`; their sources stay as they are.
  - A material type that reads textures of its own passes `view.texture_bias` to `SampleBias`, or is a little softer in views with a smaller scene that are smoothed over time.
  - `pragma.engine`: put `Smooth` after `Upscale` in the list, and count `Camera::cuts` up when a camera is moved to another place at once.
  - `pragma.component-editor`: screenshots by `Renderer::screenshot`; a fixed picture for thumbnails takes some 16 frames with `Temporal`, or one with four samples.
- **Reading the shadows of lamps takes less time** (decision #176). Pictures with them differ in single texels by rounding. Shadows need a device with 4 uniform buffers for a shader stage, 10 bindings in a group and uniform bindings of
  8,464 bytes, surroundings one with 5 and 14; on others they are off with a warning.
- **The sky and the eye, for those who do not use them yet.** To move:
  - New fields: `Environment::atmosphere`, `Camera::cuts`, `SurroundingsSettings::blend_frames`. End literals with `..Default::default()`, or `..Camera::new(target)`. `Exposure` has the variant `Auto`.
  - Surroundings of a sky or sun that changes a little in every frame follow it within some 24 frames. `blend_frames: 0` makes them at once, as before.
  - `SCENE_DATA_VERSION` is 4: the scene uniform has 48 bytes more. Build shader packages of extensions again with `tools/shaders.py build`, and compile stored SPIR-V of material types again; their sources stay as they are.
  - `pragma.engine`: put `Develop` after the features that draw the scene, count `cuts` up when a camera is moved to another place at once, and hand on the time of the game's clock in `FrameInput`, so that replays show the same.
  - `pragma.component-editor`: a new number for `cuts` when the user jumps to an object; a fixed exposure as a switch for the viewport.
- **Breaking:** `Environment` has two fields more, `ground` and `surroundings` (decisions #172 and #173). Write `Environment { sky, fog, ..Environment::default() }`; the picture stays the same.
- **Shadows and transparency, for those who do not use them yet.** To move:
  - New fields: `MaterialDesc::alpha`, `MeshInstance::{cast_shadows, receive_shadows, is_static}`, `DirectionalLight::shadows`, `PointLight::shadows`, `SpotLight::shadows`, `FrameCounters::shadows`.
    End literals with `..Default::default()`, or `..MeshInstance::new(…)`.
  - Modules of the 3D path have changed: build shader packages of extensions again with `tools/shaders.py build`; their sources stay as they are. `SCENE_DATA_VERSION` stays 3, so SPIR-V from files works on.
  - `pragma.engine`: a component for lights with `shadows`, and `is_static` for what the level says does not move.
  - `pragma.component-assets`: `alphaMode` and `alphaCutoff` of glTF become `MaterialDesc::alpha`. Until now such materials were drawn as opaque, and they still are if nobody sets it.
- **2D changes three things for those who do not use it yet.** To move:
  - `FrameCounters` has the new fields `sprites` and `culled_sprites`.
  - Views may be overlays: a feature that draws into `SceneColor` skips those with `ViewDesc::is_overlay`.
  - `DebugLines` draws in views without a depth texture too: nothing is in front of a line there.
  - `pragma.engine`: put `Scene2d` after `Scene3d` and before `SelectionOutline` in the list, hand its sprites on as commands, and pick with `object`.
  - `pragma.component-editor`: sprites give their `object` to picks where their alpha is at least one half. A sprite without `object` hides what is below from a pick.
  - `pragma.component-assets`: an atlas is a texture and rectangles in texels; say whether its alpha is premultiplied.
  - `pragma.component-ui`: a glyph atlas that is a texture asset can be shared with `Text` by `UiTexture::AssetCoverage`; pages of its own work as before. A new glyph in such an asset replaces the whole page.
  - `pragma.component-ecs` bridges: `set_tiles` for tiles that change, not `update_sprite` with a new map. `set_sprite_transform` for what only moves; `update_sprite` for the rest.

- **Quality, samples and resolution change five things.** To move:
  - `Camera` has the new fields `tier`, `anti_aliasing` and `resolution`, all `None` for what the settings say. Literals that end with `..Camera::new(target)` compile as they are.
  - `TextureDesc` of the graph has `samples`: 1 in a full literal.
  - **Extensions with shaders:** run `tools/shaders.py build` again. The view's uniform has 320 bytes, and shaders from before fail with `ShaderError::Stale`.
  - `SCENE_DATA_VERSION` is 3: compile stored SPIR-V of material types again; `MaterialProgram::from_spirv` refuses that of version 2. The layouts are the same.
  - Recordings have version 2. Those from before can be read.
  - `pragma.engine`: give the scene an executor (`Scene3d::with_executor`), or tiers and samples stay off with a warning. Add `Upscale` to the features. Hand the three fields of `Camera` on in its camera component,
    and feed `DynamicResolution` with the time of `render()` and the time between two presents.
  - `pragma.component-editor`: a menu for the three settings; show `QualityStates` while a mode is on its way, and `DrawnQuality::scene_size` beside the frame rate. Picks and gizmos need no change.
  - `pragma.component-assets`: material types may bring variants for `Low`: `MaterialProgram::from_spirv` takes them as further `MaterialVariant`s.

- **Material types at run time change three things** for those who use types already. To move:
  - `MaterialTypeId` is an id like the others: it can be stale. It still comes from `Scene3d::add_material_type`; do not keep it for another scene.
  - `Scene3dCommands` has three new methods. Who implements the trait has to add them; `SceneCommands` has them.
  - `ReplayEvent` has the new values `RuntimePipeline` and `ShaderCompiled`. Recordings from before can be read; those with such events cannot be read by an older version.
  - `pragma.component-editor`: give the scene an executor and a `SlangCompiler`, send `MaterialProgram::from_slang` with a `#line 1 "node:N"` before each
    node, and show `MaterialTypeError::messages` at the nodes. While somebody drags, wait until `MaterialTypeState::compiling` is false before the next replacement if
    the versions on the way should be seen.
  - `pragma.engine`: hand its executor to `Scene3d::with_executor`, and the states on to its tools.
  - `pragma.component-assets`: a material type is up to four SPIR-V files (`MaterialVariant`), whether it has two sides and maps, and the `SCENE_DATA_VERSION` it
    was compiled for.

- **Breaking: materials have maps** (decisions #115 to #121). A scene that uses none keeps its pictures byte for byte, its
  pipelines and its bind groups. To move:
  - `MaterialDesc` has the new fields `normal_texture`, `normal_scale`, `metallic_roughness_texture`, `occlusion_texture`,
    `occlusion_strength`, `emissive_texture` and `sampler`. Literals that end with `..MaterialDesc::default()` compile as they are.
  - `MaterialShading` has `textures` and `MaterialType` has `maps`. Both have `new`; a full literal of `MaterialShading` needs
    `textures: [None; 2]`.
  - `ImageFormat` has the new value `Rg8Unorm`, and a `GpuTexture` its `format`.
  - **Devices need** 7 sampled textures for a stage (1 before; 11 with lighting inputs, 5 before), 11 bindings in a group and
    6 vertex attributes. Vulkan guarantees more than that of each. Applications that make their own device with
    `DeviceRequirements` get them without a change.
  - **`Renderer::pipeline_keys`** has the pipelines for maps as well: 8 for each of the four vertex layouts, 16 in a scene with
    lighting inputs, and one for the view of normals. Who prewarms all keys compiles them too. Who does not gets those of a vertex
    layout in the frame that first draws a material with maps in it; that frame waits for them, so prewarm on the loading screen.
  - **Extensions with shaders:** run `tools/shaders.py build` again. `ShadingPoint` has `occlusion`, which is 1 without
    maps: multiply ambient light with it.
  - `pragma.component-assets`: read the textures of a glTF material into these fields, without repacking. Tangents of the file
    go to `MeshData::with_tangents`; without them the renderer derives its own, so nothing has to be made for a first version. Where
    tangents are made, use MikkTSpace and split the vertices of mirrored seams. Normal, metallic-roughness and
    occlusion images are linear, base color and emission are sRGB. `occlusionTexture` with the same image as
    `metallicRoughnessTexture` should be the same `TextureId`: it is then read once. A material has one sampler: take that of the
    base color, and say so where others differ. Turn green around in maps made for Direct3D. For compressed maps bring mips
    whose normals are means that are **not** normalized (BC7), so that the distance gets rougher; with BC5 put the variance of the
    normals into the roughness of the smaller mips. `texCoord` other than 0 and `KHR_texture_transform` are not supported.
  - `pragma.component-editor`: fields for the maps, their scale and strength and the sampler, and the two textures of a type;
    show the warnings `normal map`, `metallic and roughness map`, `occlusion map` and `emission map` of `ContentSkipped`.
  - `pragma.engine`: hand the new fields on in its material component, and prewarm the keys on its loading screen.

- **Breaking: the picture of 3D cameras has a tone curve by default** (decisions #111 to #114). The units of lights and
  the meaning of `Exposure` have **not** changed: lux, lumens and nits as before, so no scene needs new numbers. To move:
  - **The old picture, byte for byte:** `tonemapping: Tonemapping::None` in every `Camera`. `Camera::new` has
    `Tonemapping::AgX`: middle gray stays where it is, light above white rolls off where it was cut, and strong colors
    are a little softer. A `ViewDesc` of your own still has none.
  - `Camera` has the new fields `exposure_compensation`, `tonemapping` and `fog`, and `Environment` has `fog`. Literals
    that end with `..Camera::new(target)` compile as they are; `Environment { sky }` needs `..Environment::default()`.
  - `Exposure` has a new value, `Physical`. It was `non_exhaustive` before.
  - `pragma.engine`: compiles as it is, and gets the tone curve. `Camera3d` needs `tonemapping`,
    `exposure_compensation` and `fog`, and the environment `fog`, to hand them on. UI, clear colors, selection outlines and gizmos
    in debug lines keep their colors.
  - `pragma.component-editor` and `pragma.component-ui`: nothing to change.
  - **Extensions with shaders:** run `tools/shaders.py build` again. Light in shaders is in scene units now: multiply a
    constant in nits by `view.pre_exposure`. Write colors for the display with `display_color`, and blend them with
    `DISPLAY_BLEND`; with alpha 1 the tone curve would change them. Scene geometry ends with `surface_color` or `fogged` to be
    seen through fog. `view.exposure` in a shader is what is left of the exposure, from 1 up to 2; `ViewDesc::exposure()` is all of it.
  - `SCENE_DATA_VERSION` is 2: the scene uniform has 192 bytes, and its light is in scene units.
- `Renderer::capture` still gives nits, but its alpha is always 1, and what is darker than 2^-24 of white is lost.
- An exposure that is not a number, negative or infinite is replaced by the default one with a warning; it made the view black or white.

### Fixed

- What the reviews before M6 found:
  - Commands that remove the cause of a quarantine were thrown away.
  - `render` could wait without end for a pipeline on a busy executor (decision #247), and settings given in every frame never came.
  - A late update of a removed object brought it back, or changed the one that had taken its place; `FreeTexture` twice gave one id to two textures.
  - `recover` failed as a whole for one asset without room, and lost asset commands that were on their way; pipelines failed for good when a queue was full or memory short for a moment (decisions #250, #251).
  - Waiting settings were forgotten when making room failed.
  - Ghost shadows in 2D after a caster moved while a lamp was off, and shadows marked as drawn that were not.
  - Memory: empty mesh pages, rings, samplers of the shadow atlas and pictures of impostors were kept or lost (decision #256).
  - A sun or sky that is not finite reached the GPU; `DrawState` skipped a bind group after one with many offsets; the smaller cases of decision #260.
- A change of settings with little memory left held the textures of both levels at once, up to 829 MiB of the 861 that a card of 1 GB gives. The old ones go first now, and the second shadow atlas is no longer made at the cost of all else (decision #233).
- `AntiAliasing::Temporal` kept a trace of the past at edges for ever, up to 11 of 255, where alpha had changed or a frame was broken (decision #241).
- An exposure that was once no number or infinite stayed so for ever, and with it the picture (decision #232).
- A shadow map is drawn again when what stands in it takes another level of detail, as when the pictures of an impostor are there; it kept the shadow of the old one. The pipeline for shadows of impostors is registered at the start, so that `Renderer::prewarm` reaches it.
- After a cut (`Camera::cuts`) `Temporal` and `Upscale` used the automatic exposure of the place before for one frame. The new exposure was measured in that picture and kept a trace of it for seconds.
- `Upscale` drew dark dots along edges between two colors when the exposure followed the light and there was more or less of it than in the middle of the range. It works with the measured exposure now. Pictures with a fixed exposure stay as they are.
- After a lost device sprites were not drawn any more if a tile map, a 9-slice, a text or a shape had been there before and was gone.
- Surfaces whose format does not encode sRGB showed 3D views too dark: the output pass encodes for them now, as the UI did.
- Colors for the display overflowed from EV100 15.7 on, and highlights in sunlight were cut at 65,504 nits.

### Removed

- **Breaking: wgpu and Direct3D 12**, with `pragma_rhi` 2.0.0 at `99f00d2` (decision #107). To move:
  - remove the feature `wgpu` from every line that names `pragma_renderer`, `pragma_renderer_core` or a feature
    of yours that turned it on: Cargo refuses to resolve it. `native` stays, on by default in the facade;
  - pin `pragma_rhi`, if you name it, at the same revision with `version = "=2.0.0"`;
  - replace `Backends::VULKAN | Backends::DX12` with `Backends::VULKAN`, and drop `Provider::Wgpu` and
    `Backend::Dx12`. `Instance::new` opens Vulkan too now: GPUs come first and the null adapter last, so take
    `InstanceDescriptor::null()` where no GPU is wanted;
  - on Windows a Vulkan 1.2 driver is needed. `Instance::try_adapters` says why there is no adapter.
  Nothing else in the API of the renderer has changed; pictures, picks and capture hashes neither. The RHI's
  `docs/migration-2.0.md` has the rest.
- `--provider` of the examples and the gallery. `PRAGMA_RENDERER_PROVIDER` for the tests is
  `PRAGMA_RENDERER_GPU=required` now, which fails them without a GPU.

### Added

- **Normal, metallic, roughness, occlusion and emission maps** for the built-in material (decision #115), packed as in glTF 2.0. Tangents come
  from the vertices, or from each pixel where a mesh has none (#118). Normal maps in two or more linear channels; in the
  distance their bumps become roughness instead of sparkling (#119).
- **`TextureSampler`** for each material (decision #120): repeat, mirror or clamp for u and v, linear or nearest, and
  anisotropy up to 16.
- **Maps for material types** and two textures of their own (decision #121): `MaterialType::with_maps`,
  `MaterialShading::textures`, `pragma.maps` with `type_texture_0` and `type_texture_1`.
- Maps that are missing, or have a format that their slot cannot use, are neutral and named in the warnings of each frame.
- `ImageFormat::Rg8Unorm`, with mips made on the GPU.
- `PrepareContext::compile_now` for features that need a pipeline in the frame at hand.
- `pass_images` has models in bricks, brushed metal and cloth; `frame_budget` has the scenes `maps` and `relief`; the gallery has cloth.
- **Tone curves for each view** (decision #113): `Tonemapping::{None, Reinhard, Aces, AgX}` in `Camera` and
  `ViewDesc::with_tonemapping`, in the fullscreen pass that was there, with dithering against bands. Colors for the display (unlit
  materials, clear colors, lines, outlines, debug views, UI) are not changed by it.
- **Exposure as on a camera** (decision #112): `Exposure::Physical` with `PhysicalCamera` (aperture, shutter time, ISO),
  `Exposure::ev100`, and `Camera::exposure_compensation` in stops.
- **Pre-exposure** (decision #111): scene color holds light times a power of two next to the exposure, so that noon and starlight both fit.
  `ViewDesc::pre_exposure`; `view.pre_exposure` in shaders.
- **Exponential height fog** (decision #114): `Environment::fog` with `Fog` (density, falloff, height, start, color, and a spatial frame
  for planets and ships) or `Fog::from_visibility`; `Camera::fog` turns it off for a view. On surfaces, material types, the sky and clear colors, and exact at any
  distance from the origin. Off by default.
- Shader functions `display_color` in `pragma.view`; `fogged`, `has_fog`, `fog_amount`, `fog_along` and `background_color` in
  `pragma.scene3d`; `surface_color` in `pragma.shading`.
- `pass_images` shows the models with every curve, in fog, in bright sunlight and by one weak lamp; `frame_budget` takes `--tonemap` and `--fog`.
- **Extension points of the 3D path** (decisions #96 to #106; guide: `docs/extensions.md`). Programs that use none
  draw the same pictures with the same work.
  - **Lighting inputs:** a feature computes indirect light, reflections, ambient occlusion or a shadow of the sun
    for each pixel and gives it to `LightingInput::set`. The scene is made with `Scene3d::with_lighting_inputs`.
  - **Scene geometry:** what implements `SceneGeometry` and is wrapped in `GeometryFeature` is drawn in the depth and color
    passes, and is lit, picked and outlined like meshes.
  - **Material types:** `Scene3d::add_material_type` takes a `MaterialType`, a shader with one function;
    `Scene3dCommands::set_material_shading` gives a material such a type and eight rows of parameters. One- or two-sided.
    Until its pipelines are compiled, or while the device has no room for its parameters, the built-in shader stands in.
  - **Scene data:** `SceneData`, `SceneView`, `SceneLayouts` and `VisibleObjects::resident` for features and their
    passes, also compute. `docs/scene-data.md` has the layouts under `SCENE_DATA_VERSION`.
- `RenderFeature::build_stage` with `BuildStage`: passes before and between those of the scene.
  `PrepareContext::{ask, ask_all}` and `RenderGraphBuilder::{asked, written_slot, is_readable}`: a feature asks for the
  depth of a view, and the prepass runs. `ShaderLibrary::check_variant`.
- Shader modules `pragma.screen`, `pragma.shading`, `pragma.material`, `pragma.materials` and `pragma.vertices`;
  `object_box`, `mesh_layout` and `table_row` in `pragma.draw3d`; `view_light` and `view_light_count` in `pragma.lights`.
  `tools/shaders.py` knows `includes`.
- `samples/`: a cartoon material, shapes drawn by marching, light that bounces off walls, and a gallery of them.
- **Levels of detail** (decisions #92 to #95): `MeshData::with_lods` takes coarser meshes (`MeshLod`), each with the
  size in pixels below which it is drawn, or a default by its triangles. Every view picks a level per
  object with hysteresis and fades between two in a dither pattern, by the time in `FrameInput`.
  `LodSettings` has a bias, a forced level and the time of the fade; `FrameCounters::{lods,
  lod_triangles_saved}`, `VisibleInView::{level, lods}` and `DebugView::LodLevels` show what is drawn.
  Meshes without levels are drawn as before. `AssetError::Lod` says what is wrong with levels.
- `pragma.draw3d` has `object_detail`, `faded_out` and `detail_level`.
- `pass_images` shows the teapot and Suzanne at every level and between two, and takes `--size` and
  `--only`; `frame_budget` has the scene `parade`; every example takes `--no-lod`.
- **Point and spot lights** (decisions #86 to #88): `Light::Point` and `Light::Spot` in lumens, with
  `f64` positions, an optional spatial frame, a range and render layers. An unchanged light uploads
  nothing, and neither does one in a frame that moves. `LightSettings` has the illuminance at which a
  light ends, the clusters of a view and how many lights each takes; `FrameCounters::lights`
  (`LightCounts`) and a warning say when a cluster was full. `DebugView::LightsPerCluster`.
- Shader module `pragma.lights`: the built-in material's model for one light and the lights of a pixel.
- **Depth prepass** (decisions #89, #90): the depth of a 3D view is drawn first, so that hidden
  surfaces are not shaded. By default (`DepthPrepass::Auto`) in views that point or spot lights reach;
  `On` and `Off` are for all views. The picture is the same. Every example takes `--prepass` and
  `--no-prepass`.
- `frame_budget` has scenes at night: `lamps`, `city`, `convoy`, `panels`, `lampviews` and `statues`; `--size`
  sets the size of the picture and `--no-lights` leaves the lamps dark.
- **A view draws only what it can see** (decisions #78 to #82): render layers, spatial frames, cells
  and objects are tested in that order against any view, perspective or orthographic, and each view
  has its own list and batches. `RenderLayers` with `MeshInstance::layers` and `Camera::layers`;
  `MeshInstance::draw_distance` and `Camera::draw_distance`; objects smaller than
  `CullSettings::min_screen_size` (1 pixel) are left out unless `MeshInstance::always_draw`;
  `CullSettings::freeze` draws what one camera saw while others look around, and
  `CullSettings::enabled` turns it all off.
- `VisibleObjects`: which mesh instances each view drew, for the engine through
  `Renderer::frame_data` and for features through the frame table. `FrameCounters::culling`
  (`CullCounts`) says how many were left out and why.
- Visibility for features: `PrepareContext::{view_volume, volume_in, sees}` with `ViewVolume`,
  `FrameVolume` and `LocalVolume`, `MeshInstance::bounds`, `Assets::joint_bounds`,
  `ViewDesc::sees_like`. `PrepareContext::{pool, profile, frames_changed, poses_revision}`;
  `FrameTable::{take, put}` keep a value's memory from frame to frame.
- `frame_budget` has scenes larger than a view: `world`, `overview`, `around`, `fleets`, `traffic`,
  `dust` and `yard`, takes `--workers`, `--objects` and `--out`, and prints the time of culling
  alone. Every example takes `--no-culling` and `--every-size`.
- Negotiate binding limits and optional BC1–7 and ASTC 4×4 LDR through
  crates.io `pragma_rhi` 1.2.0. Generate uncompressed mip levels on the GPU.
- Schedule mesh and image producers, select ready jobs through frame input,
  retain sources or request replacements, and recover after simulated device loss.
- Prewarm structural pipeline variants, count skips and fallbacks, and reload
  registered dependents as a batch while keeping working pipelines on failure.
- Record and replay versioned frame streams with application payloads, resource
  hashes, completion events, range selection and prewarm lists.
- Shaders as Slang modules with committed SPIR-V and a manifest of hashes;
  `ShaderPackage` for the shaders of extensions; `tools/shaders.py` builds and checks
  both with a pinned `slangc`. `docs/shaders.md` documents the stable modules.
- `DrawObject` in `pragma_renderer_3d`: draw meshes from another feature with the accessors of
  `pragma.draw3d`. Example `custom_shader`.
- Spatial frames (decision #73): `SceneCommands::{add_spatial_frame, update_spatial_frame,
  remove_spatial_frame}`, `SpatialFrame`, `MeshInstance::frame`, `Camera::frame` and
  `ViewDesc::with_place`. A ship or a planet moves with everything in it for the cost of a table
  entry; positions are precise at any distance.
- Resident objects (decision #74): `ResidentBuffer`, `PrepareContext::{objects, sync_resident,
  enter_cell, leave_cell, frame_pose, hold_object_index, release_object_index, skipped}`,
  `PrepareContext::list_objects`, `RingUse::Table` and `PassContext::instance_bind_group`.
- `DrawState`: sets a pass's pipeline, bind groups and buffers only when they differ, and counts
  them. The 3D and the UI passes use it.
- `RenderError::LimitExceeded` and `RenderWarning::ContentSkipped`: what is over a limit is left
  out alone. `Assets::changes`. `FrameCounters::{bind_groups, buffers}` and
  `PassContext::count_state`.
- One device for the renderer and others, such as a GPU solver whose buffers a feature
  reads: `Renderer::{from_device, device_mut, device_epoch, recover_with_device,
  release_external_buffer}`, `PrepareContext::device_epoch` and `DeviceRequirements` to join what
  each needs (decision #70). Example `shared_device`.
- `RenderError::UnsupportedDevice` names the limit a device lacks;
  `RenderWarning::LimitsReduced` lists what is below WebGPU's defaults (decision #69).
- `SkipReason::WindowGone`: the window of a surface was destroyed.
- `InitContext::release_shader_module` (decision #71).
- Example `frame_budget` and `views_pick --budget`: CPU and GPU times of whole frames in the same
  form for every provider. `views_pick --lockstep` compares providers. `pass_images` shows
  the Utah teapot and Suzanne. `tools/validated.py` runs a command under the validation layer.
- `PipelineCache::startup_with` for a variant, `Renderer::shaders`, `SHADERS` in the
  core, 2D and 3D crates, and the feature `hot-reload` with `SlangCompiler`.

### Changed

- **Breaking for shaders:** `load_material` moved from `pragma.draw3d` to `pragma.materials`, `pull_position` to
  `pragma.vertices` (decision #105): add the import. Every shader that imports a module of the 3D path must be built again with
  `tools/shaders.py build`.
- **Breaking** for own implementations of `Scene3dCommands`: they need `set_material_shading`.
- Group 3 of the bind group convention is visible to compute shaders.
- Of two opaque surfaces at exactly the same depth the one drawn last is seen, not the first
  (decision #89). Single pixels
  change where objects stand in each other; move them apart if the other one should be seen.
- The scene uniform of `pragma.scene3d` is 160 bytes instead of 96. Shaders that import it compile
  again as they are: run `tools/shaders.py build` on extensions.
- **Breaking: lists of objects belong to a view** (decision #79). `Ring::list_objects(slots)` became
  `PrepareContext::list_objects(view, &[Listed])`: list an object's `DrawObject::listed()` for each
  view and draw the range in that view alone. A feature that keeps its lists adds its cells with
  `PrepareContext::add_cells` and writes them with `Ring::write_list`. Shaders that import
  `pragma.draw3d` must be built again; their sources stay as they are.
- **Breaking:** `MeshInstance` has the fields `layers`, `draw_distance` and `always_draw`, `Camera`
  has `layers` and `draw_distance`: end a literal with `..MeshInstance::new(…)` or
  `..Camera::new(…)`. The counters of draws, instances and triangles count what each view draws.
- A joint palette uploads only while a view draws its object. A spatial frame that comes or goes
  costs what is in it, not every object in any frame (decision #82), and scattered
  changes of a `ResidentBuffer` no longer upload what is between them (decision #84).
- **Breaking: objects stay on the device.** A frame uploads what changed in it: with a moving camera
  over still objects a table of 48 bytes for each cell of 1024 m and view. Group 3 has three
  storage buffers: draw with `instance_bind_group` and the range of `PrepareContext::list_objects`; layouts
  of an own `pragma::lit` pipeline take `BindLayouts::draw` as before. `object_record` (never
  released) became `DrawObject`: keep one per instance, `update` it on a change, `release` it.
- **Breaking:** `MeshInstance` and `Camera` have a field `frame`; set `frame: None` in a literal
  without `..`. The view uniform is 304 bytes. A device needs 4 storage buffers per stage, which
  Vulkan guarantees.
- **Materials share one storage buffer** (decision #75), and a bind group belongs to a set of
  textures: materials that differ in values only are drawn together. A changed material uploads 48
  bytes. `object_material` in `pragma.draw3d` gives a feature with materials of its own their
  index. Binding 0 of group 2 of an own `pragma::lit` pipeline is a read-only storage buffer now.
- `GpuMesh::{base_vertex, first_index, index_range}`: meshes start at a multiple of their stride in
  a page, so bind the whole page and draw with them. `vertex_offset` is no aligned offset for a
  storage binding any more.
- Object indices stay with an object while it lives (`PrepareContext::object_index`), and
  `object_count` is the highest index so far.
- **Breaking: native Vulkan by default.** The features `native` (default) and `wgpu`
  choose what is built; without `wgpu`, `Provider::Wgpu` and D3D12 are not there. Create the
  instance with `Instance::try_new(&desc, Provider::Native)` (decision #68).
- Without `required_limits` the renderer asks for WebGPU's default limits only as far as the
  adapter has them, so smaller devices start.
- `InitContext::shader_module` returns one shared module for each variant. Do not destroy
  it: release it. The renderer keeps it while a registered pipeline waits for its prewarm
  (decision #77). The cap on registered pipelines is 8192.
- A surface is configured with the window's size when it differs from the one asked for; a
  surface without a size is skipped as `Minimized`.
- **Breaking: shaders are SPIR-V built from Slang.** `ShaderLibrary` takes
  `ShaderPackage`s through `add_package`; `add_module`, `compose`, `compose_with`,
  `ComposedShader`, `SourceMap`, `VIEW_MODULE` and `FULLSCREEN_MODULE` are gone, and
  variants come from a fixed list. `ShaderError` has new variants and is non-exhaustive.
  `Renderer::reload_shader_module` needs the feature `hot-reload` and a `SlangCompiler`.
  A replay of a stream with shader reloads needs Slang sources in it.
- `pragma_rhi` comes from a pinned git revision until its 2.0 (decision #65), now its stage S11: on
  native Vulkan pipelines compile in the background (decision #72).
- **Breaking for custom GPU consumers.** `GpuMesh` now references ranges of
  shared pages. Respect offsets, stride, position decoding and packed attributes.
  Static strides are 20 or 28 bytes. Skin data adds 12 bytes. Upload remaps
  triangle and vertex order unless the mesh opts out. Resident frame slots
  upload dirty spans.
- Frame capture hashes now include tagged asset operations, IDs, retention and
  mesh packing inputs. Re-record captures across this change.

### Fixed

- **Instances that wait for room.** On a device without room for another object, a drawn instance that was hidden or
  that a limit put out left its place empty, and a waiting one got in only after some other change. It gets in
  in the same frame now, and in the next one if the place was freed while objects were written.
- **Lights that wait for room.** The same for a light that goes dark or is refused: one that waits shines in the same
  frame.
- **UI pages after a lost device.** A device lost while page commands were applied dropped the rest of them: after
  `Renderer::recover` pages were missing or old, for good. The copy that restores the pages takes every command now.
- Thousands of picks in one frame failed it, or the next one, on native Vulkan with "limit
  `live_memory_allocations` exceeded": each pick was a readback with memory of its own. Picks close
  to each other now share one, and too many wait for later frames (decision #91).
- Removing a light or a camera freed the id of a *mesh instance*: after that, new instances could
  replace ones that were still there, and removed ones could stay. Every kind has its own ids again.
- A pipeline that arrived after its shader module was destroyed stayed in the RHI's cache: every
  hot reload and prewarm kept memory.
- A bind group that cannot be made, such as one of a dead foreign buffer, fails its feature, not
  the frame.
- A pick that the device refuses because too many reads are pending is asked again in a later
  frame instead of being answered with nothing.
- A transient graph texture that is only copied gets a usage that allows a view: the
  newer RHI refuses one otherwise, and `PassContext::texture` promises it.
- Sample the flat normal as linear data and use a magenta checker for failed textures.
- Replace nested outline shader loops with one bounded traversal to avoid a WARP
  readback stall at the full-size viewport resize.
- A failed asset replacement retains the last ready revision. A delayed replacement
  for a removed ID no longer displaces the next occupant of its slot.
- Isolate the allocation test from asynchronous debug watchdog startup while
  retaining the process-wide zero-allocation requirement.

- Wireframe diagnostics now build the full barycentric vector without a
  dynamically indexed output store, which the DX12 FXC compiler rejected.

### Changed

- The renderer requires `pragma_rhi` 1.2.0 or later within 1.x for optional texture
  compression, reusable command recording and borrowed submission.

- Independent render passes can now record concurrently on the supplied pool.
  Declare every access. GPU submission and error selection retain graph order.
  The renderer caches eight compiled shapes and reuses their recording storage.

- The transient pool now shares matching textures and buffers across disjoint
  pass intervals. Initialize transient contents before reading them. Passes
  must declare each version they resolve through `PassContext::texture` or
  `PassContext::buffer`. Undeclared versions return `UnknownResource`.

### Added

- `Renderer::render_into` reuses a previous frame report. A strict null-backend
  allocation test covers the calling thread and workers during warm clears.

- Texture history pairs, lazy blackboard fallbacks, typed feature settings,
  optional profiling scopes, frame decision bits and seeds, and a graph cache
  hit flag in frame counters.

- GPU skinning for Choreia (#58). `MeshData::with_skin` accepts four influences per
  vertex. `Scene3dCommands::set_joint_palette` updates one instance. Lit draws,
  picking and the E4 debug views follow the same pose.

- Editor E4 (decision #36). Per-camera world normals, additive overdraw and barycentric
  wireframe, plus asynchronous HDR view screenshots via `Renderer::capture` and
  `Renderer::poll_capture`. Run `views_pick --diagnostics` to exercise the three modes.

- Editor slice R3 (stage E3 of pragma.engine, the editor), DECISIONS #57:
  - Views on render textures: `RenderTarget::Texture(TextureId)`, `RenderTextureDesc`,
    `RENDER_TEXTURE_FORMAT`, `SceneCommands::add_render_texture` and `resize_render_texture`
    (render textures are texture assets: the UI path draws them as `UiTexture::Asset`; they
    render before every surface; resizes leak nothing), `Assets::render_texture`,
    `GpuTexture::width` and `height`, `Renderer::read_render_texture`; several views per frame
    on any mix of textures and surfaces; frames with render textures and no surface render too.
  - The object-id target (DECISIONS #36): `ViewDesc::with_object_ids`, the `SceneObjectIds`
    slot (`OBJECT_ID_FORMAT`, `R32Uint`), `PrepareContext::object_index` and `object_count`,
    `ViewDesc::contains_pixel`.
  - Asynchronous picking: `Renderer::pick` → `PickRequest`, answered by `PickResult`s in
    `FrameReport::picks` without stalling the pipeline; `Renderer::pending_picks`.
  - 3D: `MeshInstance::object` and `with_object` (the stable id drawn into the object-id
    target), `Camera::object_ids`, `Camera::debug_view` with `DebugView::ObjectIds` (the ids in
    false colors); the `SelectionOutline` feature (`"outline"`, optional) with `Outline`,
    `OutlineCommands`, `OutlineCommand`, `OUTLINE_GROUPS`, `MAX_OUTLINE_WIDTH`.
  - The `views_pick` example: one scene in a perspective, a top and a false-color object-id
    view on render textures shown as UI panels, a scripted cursor picking objects with outlines
    and an id label, clicks selecting, a window resize; on the null backend or WARP / lavapipe
    with PNG screenshots and video frames; CI uploads them with the R2 media as the
    `renderer-r3-media` artifact. `render_sim` adds a render-texture viewport, object ids, an
    outline and a pick per frame.

- Editor slice R2 (stage E2 of pragma.engine, the first UI), DECISIONS #55, #56:
  - The UI path (`pragma_renderer_2d`, facade feature `2d`): the `UiRenderer` feature (`"ui"`,
    optional) draws indexed, textured triangle lists with a scissor rectangle per batch after
    post-processing, at each surface's native resolution, premultiplied-alpha blended in linear
    light; `UiFrame` (validated vertices, indices and `UiBatch`es of one layer of a surface;
    layout size and scale for resize and scale factors), `UiVertex` (physical pixels, sRGB
    premultiplied RGBA8 color), `ui_color`, `UiTexture` (white, a page, a texture asset),
    texture pages (`UiTextureDesc`, `UiTextureFormat`, `UiFilter`, `UiTextureId`) created,
    partially updated by region, re-created and freed by `UiCommands`; retained layers set and
    cleared by command; empty scissors culled; `UiError`.
  - Core: the overlay stage `RenderFeature::build_overlay` with `OverlayTarget`;
    `PrepareContext::targets` and `target_format`; offscreen surfaces
    (`Renderer::add_offscreen_surface`, `read_surface`, `remove_offscreen_surface`,
    `OFFSCREEN_FORMAT`); `RingUse::Index`; `FrameCounters::ui_batches` and
    `ui_culled_batches`; primitive meshes `MeshData::cube`, `cuboid`, `sphere`, `plane` with
    `AssetError::InvalidShape`.
  - The `ui_path` example: the R1 scene with a UI layer (translucent rounded 9-slice panels, a
    glyph atlas filled by partial updates, a scissor-clipped list, a culled batch, an image, a
    second layer, a resize) on the null backend or a real GPU (`--adapter warp|lavapipe`), with
    PNG screenshots and video frames (`--out`); CI renders it on WARP and lavapipe and uploads
    the images, an MP4 and a GIF as the `renderer-r2-media` artifact. `render_sim` draws a UI
    layer too; both compare capture hashes on 1 and 4 workers.

### Changed

- Debug lines are cheaper and bounded (pragma.engine's sandbox: the debug layers cost 3.2 ms
  a frame on 16,000 lines before, about 0.7 ms after; docs/roadmap.md, "Debug lines
  performance"). `DebugLines` counts each shape's segments exactly and writes the vertices
  straight into the frame's ring, one copy per segment, without the intermediate segment list;
  circles come from a unit-circle table computed once (two `sin_cos` per segment before); a
  shape's center is made camera-relative in `f64` and its extent added in `f32`; the per-frame
  list of views keeps its memory. At most `DebugLines::MAX_LINES` (2¹⁸) segments are drawn a
  frame over all views: shapes past the budget are skipped whole and reported by a
  `RenderWarning::Feature` warning, instead of growing the ring without limit (a full engine
  `DebugDraw` of capsules needed 720 MB and failed the feature with `OutOfMemory`).
- The frame capture hash reads long inputs (the ring, uploads) a 64-bit word at a time in four
  lanes instead of byte by byte: hashing the sandbox's 1 MB ring took 1.7 ms. Hashes of inputs of
  32 bytes or more differ from the byte-wise FNV-1a of before. Recorded frame streams store these
  hashes, so the algorithm is part of the stream format from now on.

- The 3D path's instance data carries the object index (the normal matrix as three columns);
  its lit and sky pipelines have variants with the object-id target (DECISIONS #57).
- `PrepareContext::targets` lists render textures (first) and surfaces.

- `SceneCommands` is `Send + Sync`: `SceneCommands::push` and `ExtractContext::commands` take
  command types that are `Send + Sync + 'static` (DECISIONS #56).

- Editor slice R1 (stage E1 of pragma.engine, the sandbox), DECISIONS #53, #54:
  - Core: `Renderer` (device, several surfaces, frames in flight; `render` → `FrameReport` with
    `FrameOutcome`, counters, warnings and a capture hash; surface errors skip frames),
    `RendererDescriptor`, `SurfaceDesc`, `FrameInput`.
  - The render graph with its final API (`RenderGraphBuilder`, raster / compute / transfer
    passes, versioned `GraphTexture` / `GraphBuffer`, imported resources, bind groups over graph
    resources, blackboard slots `SceneColor`, `SceneDepth`, `Output`, typed
    `RenderGraphError`, pass culling, DOT and Mermaid export) and simple internals.
  - `RenderFeature` with `Criticality`, quarantine of failing optional features (errors and
    panics), `retry_feature`; `InitContext`, `ExtractContext`, `PrepareContext`, `PassContext`,
    `FrameTable`.
  - `SceneCommands` with ids reserved when recorded (`IdSpace`, `define_id!`, `IdTable`) and
    asset commands: add / replace in place / remove meshes, textures, materials.
  - Assets: `MeshId`, `TextureId`, `MaterialId`, validated `MeshData` and `ImageData`,
    `MaterialDesc`, uploads, fallback textures (`Assets`).
  - GPU data: the bind group convention (`BindLayouts`, `gpu::group`) and the per-frame `Ring`
    with dynamic offsets; `ByteWriter`.
  - Shaders: `ShaderLibrary` with `#import` modules and a source map for compile errors;
    built-in `pragma::view` and `pragma::fullscreen`.
  - Large worlds: `pragma_math::LargeTransform`, camera-relative `f32` uploads, reversed-Z
    `Depth32Float` with an infinite far plane (DECISIONS #29).
  - 3D: `Scene3d` (mesh instances, cameras, one directional light, a simple lit material, a
    gradient sky or a clear color, manual exposure) fed by `Scene3dCommands`; `DebugLines` with
    lines, arrows, boxes, spheres, circles, capsules and the infinite `Grid` from
    `DebugCommands`.
  - The `render_sim` example: the whole frame on the null backend, capture hashes equal on 1 and
    N workers (run in CI).
- Dependency on `pragma_math` 0.3.0 as a git dependency pinned by `rev` (DECISIONS #53); the
  repository is public, CI fetches it without a token.

### Changed

- The profiler leaves the renderer and becomes the plugin `pragma.plugins-profiler` (DECISIONS #52,
  superseding #43): profiles, `tracing`/`puffin`, Chrome-trace export, replay benchmarks and hitch
  capture move there; the renderer keeps stable-named scopes for an optional `ProfileSink`,
  `FrameReport` counters, GPU timings per pass and the capture stream API (architecture §12a).

### Added

- Design: PBR quality tiers `Low` / `Medium` / `High` (DECISIONS #19, architecture §6.4a).
- Design: point-light shadows in the shared atlas (#20); shadow budget, priorities and caching
  (#21); physical light units and automatic exposure (#22); dynamic sky and environment (#23)
  (architecture §6.1, §6.5, §6.7, §8).
- Design: 2D lighting with tiled forward shading, normal-mapped sprites and light layers (#24);
  2D shadows from a jump-flood distance field of occluders (#25) (architecture §7.1, §7.2).
- Design: particles and the `pragma_renderer_vfx` crate (#26); clustered decals, distortion,
  screen effects and outlines (#27); indirect draws in `pragma_rhi` before effects, which become
  M6, moving the ECS bridge to M7, hardening to M8 and 1.0 to M9 (#28) (architecture §8a).
- Workspace: the `pragma_renderer_vfx` crate (layer 1) and the facade feature `vfx`.
- Design, from a review of what the base lacked: large-world precision (#29), asset commands
  (#30), mesh LOD and draw distance (#31), resolution scaling (#32), instance groups (#33),
  render settings and presets (#34), the UI path (#35), debug views, screenshots and picking
  (#36), an example with a window (#37), fog (#38), local reflection probes (#39), SSAO in the
  base (#40), morph targets (#41); determinism, recording and replay (#42) and profiling on
  deterministic replays (#43) (architecture §3.1, §6–§8, §12a).
- Design review: settings across layers, precision for every positioned object and a finite
  cluster range, determinism completeness, sprites in 3D views, auxiliary targets with MSAA, the
  hardware baseline and binding budget, the shader permutation policy — folded into the
  decisions they change (#34, #29, #42, #24, #40 and #36, #17, #16).
- Design: near-lossless speed-ups — compact vertex formats (#44), index and vertex order
  optimization (#45), small-object culling and light influence radii (#46), static shadow caches
  (#47), impostors (#48), motion vectors and TAA / TAAU (#49), two-phase GPU occlusion culling
  (#50), render bundles in `pragma_rhi` (#51) (architecture §6.2–§6.11, §8, §9, §11, §13).

### Changed

- The decision log was consolidated before implementation: amendments folded into the
  decisions they changed, obsolete parts removed (the GPU-particle fallback without indirect
  draws; the milestone renumbering, now stated in #9 and #28). From M1 on it is append-only.

## [0.0.1] - 2026-12-08

The repository foundation and the design (M0).

### Added

- Workspace: `pragma_renderer_core` (layer 0); `pragma_renderer_3d`, `pragma_renderer_2d`,
  `pragma_renderer_post` (layer 1); the `pragma_renderer` facade with features `3d`, `2d`,
  `post` (layer 2). Edition 2024, toolchain 1.99.0, MSRV 1.88, the ecosystem's lints.
- `RenderError`, converting from `pragma_rhi::RhiError`; `pragma_rhi` 1.x re-exported.
- `deny.toml`, `layers.toml`, `tools/audit_workspace.py`; CI on Windows and Linux (fmt, clippy,
  tests, docs, each facade feature, MSRV, cargo-deny, audit).
- Documentation: README, architecture (the design), roadmap, decision log #1–#18, contributing.
