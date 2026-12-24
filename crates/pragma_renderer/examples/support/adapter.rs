//! `--provider` and `--adapter` of the examples: which GPU they run on; `--no-culling`: views draw
//! everything; `--every-size`: they draw what is smaller than a pixel too; `--prepass`
//! and `--no-prepass`: their depth comes first in all of them, or in none; `--no-lod`: meshes keep
//! their finest level. The renderer itself never
//! chooses; it takes the adapter it is given (DECISIONS.md #68).

use std::error::Error;

use pragma_renderer::core::RenderSettings;
use pragma_renderer::d3::{CullSettings, DepthPrepass, LodSettings};
use pragma_renderer::pragma_rhi::{
    Adapter, Backend, Backends, DeviceType, Instance, InstanceDescriptor, Provider, ProviderError,
};

/// What the command line asked for: native Vulkan unless told otherwise.
#[derive(Debug, Clone)]
pub struct Choice {
    provider: Provider,
    /// `null`, `any`, `lavapipe` or `warp`.
    pub adapter: String,
    /// Views draw what they can see; not with `--no-culling`.
    pub culling: bool,
    /// Views draw what is smaller than a pixel too.
    pub every_size: bool,
    /// Whether views draw their depth first.
    pub prepass: DepthPrepass,
    /// Meshes with levels of detail get them; not with `--no-lod`.
    pub lod: bool,
}

impl Choice {
    pub fn new(adapter: &str) -> Self {
        Self {
            provider: Provider::Native,
            adapter: adapter.to_owned(),
            culling: true,
            every_size: false,
            prepass: DepthPrepass::default(),
            lod: true,
        }
    }

    /// The settings of a renderer.
    pub fn settings(&self) -> RenderSettings {
        let mut settings = RenderSettings::default();
        let mut culling = CullSettings::default();
        culling.enabled = self.culling;
        if self.every_size {
            culling.min_screen_size = 0.0;
        }
        settings.set(culling);
        settings.set(self.prepass);
        settings.set(LodSettings {
            forced: (!self.lod).then_some(0),
            ..LodSettings::default()
        });
        settings
    }

    /// Takes `flag`, with its value if it has one, when it is one of those above.
    pub fn accept(
        &mut self,
        flag: &str,
        args: &mut impl Iterator<Item = String>,
    ) -> Result<bool, Box<dyn Error>> {
        match flag {
            "--no-culling" => {
                self.culling = false;
                return Ok(true);
            }
            "--every-size" => {
                self.every_size = true;
                return Ok(true);
            }
            "--no-lod" => {
                self.lod = false;
                return Ok(true);
            }
            "--prepass" => {
                self.prepass = DepthPrepass::On;
                return Ok(true);
            }
            "--no-prepass" => {
                self.prepass = DepthPrepass::Off;
                return Ok(true);
            }
            _ => {}
        }
        if flag != "--provider" && flag != "--adapter" {
            return Ok(false);
        }
        let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
        if flag == "--adapter" {
            self.adapter = value;
        } else {
            self.provider = match value.as_str() {
                "native" => Provider::Native,
                "wgpu" => Provider::Wgpu,
                _ => return Err(format!("unknown provider `{value}`: native or wgpu").into()),
            };
        }
        Ok(true)
    }

    /// The instance and its first adapter of that name.
    pub fn open(&self) -> Result<(Instance, Adapter), Box<dyn Error>> {
        if self.adapter == "null" {
            let instance = Instance::new(&InstanceDescriptor::null());
            let adapter = instance.adapters().pop().ok_or("no null adapter")?;
            return Ok((instance, adapter));
        }
        let desc = InstanceDescriptor {
            backends: Backends::VULKAN | Backends::DX12,
            ..InstanceDescriptor::default()
        };
        let named = |error| match error {
            ProviderError::NotCompiled(provider) => {
                let feature = format!("{provider:?}").to_lowercase();
                format!("built without `{feature}`: add `--features {feature}`")
            }
            other => other.to_string(),
        };
        let instance = Instance::try_new(&desc, self.provider).map_err(named)?;
        let mut adapters = instance.try_adapters().map_err(named)?;
        // `any` is a Vulkan one if there is, so that both providers draw with the same driver.
        adapters.sort_by_key(|adapter| adapter.info().backend != Backend::Vulkan);
        let adapter = adapters
            .into_iter()
            .filter(|adapter| adapter.info().backend != Backend::Null)
            .find(|adapter| self.adapter == "any" || software_name(adapter) == Some(&self.adapter))
            .ok_or_else(|| format!("no `{}` adapter from {:?}", self.adapter, self.provider))?;
        Ok((instance, adapter))
    }

    /// The provider, the backend and the adapter, for the log.
    pub fn describe(&self, adapter: &Adapter) -> String {
        let info = adapter.info();
        let provider = if info.backend == Backend::Null {
            Provider::Null
        } else {
            self.provider
        };
        format!("adapter: {provider:?} {:?} {}", info.backend, info.name)
    }
}

/// The name of a software adapter.
fn software_name(adapter: &Adapter) -> Option<&'static str> {
    let info = adapter.info();
    match (info.backend, info.device_type) {
        (Backend::Dx12, DeviceType::Cpu) => Some("warp"),
        (Backend::Vulkan, DeviceType::Cpu) if info.name.contains("llvmpipe") => Some("lavapipe"),
        _ => None,
    }
}
