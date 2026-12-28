//! Many things and things that change their shape: a field in instance groups whose far ones are impostors, and
//! faces with morph targets (DECISIONS.md #203 to #205).

use std::error::Error;

use pragma_renderer::core::{RenderTarget, SceneCommands};
use pragma_renderer::d3::{Camera, LightId, Scene3dCommands};

use crate::faces::{self, Faces};
use crate::field::{self, Field, Made};
use crate::view::Kind;

/// How many things are in the field, and that one of so many parts of them hops.
const COUNT: u32 = 10_000;
const PARTS: usize = 10;

enum Things {
    Field(Field),
    Faces(Faces),
}

/// What is there, with its sun.
pub struct Many {
    things: Things,
    sun: LightId,
}

impl Many {
    pub fn new(c: &mut SceneCommands, kind: Kind, shadows: bool) -> Result<Self, Box<dyn Error>> {
        if kind == Kind::Faces {
            faces::sky(c);
            return Ok(Self {
                things: Things::Faces(Faces::new(c, 18)?),
                sun: c.spawn_light(faces::sun(shadows)),
            });
        }
        field::sky(c);
        Ok(Self {
            things: Things::Field(Field::plant(c, COUNT, Made::Groups, true, true)?),
            sun: c.spawn_light(field::sun(shadows)),
        })
    }

    /// As it is at `time`. Gives the camera for it.
    pub fn step(
        &mut self,
        c: &mut SceneCommands,
        time: f64,
        target: RenderTarget,
    ) -> Result<Camera, Box<dyn Error>> {
        match &mut self.things {
            Things::Field(field) => {
                field.hop(c, PARTS, time as f32)?;
                // Along the rows and back: meshes become pictures and meshes again.
                let mut camera = field::camera(target);
                camera.position.y += 2.0;
                camera.position.z -= 40.0 * (1.0 - f64::cos(time * 0.15));
                Ok(camera)
            }
            Things::Faces(faces) => {
                faces.pose(c, time as f32)?;
                Ok(faces::camera(target))
            }
        }
    }

    pub fn remove(self, c: &mut SceneCommands) {
        c.despawn_light(self.sun);
        match self.things {
            Things::Field(field) => field.remove(c),
            Things::Faces(faces) => faces.remove(c),
        }
    }
}
