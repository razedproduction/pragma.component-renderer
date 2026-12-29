//! `--adapter` of the examples: which GPU they run on; `--no-culling`: views draw
//! everything; `--every-size`: they draw what is smaller than a pixel too; `--prepass`
//! and `--no-prepass`: their depth comes first in all of them, or in none; `--no-lod`: meshes keep
//! their finest level. The renderer itself never
//! chooses; it takes the adapter it is given (DECISIONS.md #68).

use std::error::Error;

use pragma_renderer::core::RenderSettings;
use pragma_renderer::d3::{CullSettings, DepthPrepass, LodSettings};
use pragma_renderer::pragma_rhi::{
    Adapter, Backend, Backends, DeviceType, Instance, InstanceDescriptor,
};

/// What the command line asked for.
#[derive(Debug, Clone)]
pub struct Choice {
    /// `null`, `any`, `lavapipe`, or `nvidia`: a card of theirs beside whatever else the machine has.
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
        self.put(&mut settings);
        settings
    }

    /// Adds them to `settings`.
    pub fn put(&self, settings: &mut RenderSettings) {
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
        if flag != "--adapter" {
            return Ok(false);
        }
        self.adapter = args.next().ok_or("--adapter needs a value")?;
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
            backends: Backends::VULKAN,
            ..InstanceDescriptor::default()
        };
        let instance = Instance::new(&desc);
        let mut adapters = instance.try_adapters()?;
        let fits = |adapter: &Adapter| match self.adapter.as_str() {
            "any" => true,
            "nvidia" => {
                let info = adapter.info();
                info.vendor == 0x10de && info.device_type == DeviceType::DiscreteGpu
            }
            name => software_name(adapter) == Some(name),
        };
        let Some(at) = adapters.iter().position(fits) else {
            let names: Vec<_> = adapters.iter().map(|a| a.info().name.clone()).collect();
            let there = names.join(", ");
            return Err(format!("no `{}` adapter, only: {there}", self.adapter).into());
        };
        let adapter = adapters.swap_remove(at);
        Ok((instance, adapter))
    }

    /// The backend and the adapter, for the log.
    pub fn describe(&self, adapter: &Adapter) -> String {
        let info = adapter.info();
        format!("adapter: {:?} {}", info.backend, info.name)
    }
}

/// The name of a software adapter.
fn software_name(adapter: &Adapter) -> Option<&'static str> {
    let info = adapter.info();
    match (info.backend, info.device_type) {
        (Backend::Vulkan, DeviceType::Cpu) if info.name.contains("llvmpipe") => Some("lavapipe"),
        _ => None,
    }
}
