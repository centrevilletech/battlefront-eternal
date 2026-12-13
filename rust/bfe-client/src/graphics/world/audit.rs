//! A fixed-battle capture can render one additional frame without a given
//! layer. Never change the game, the shared draw publication or future frames.
use super::{Actors, World};
use crate::scene::View;
use bfe_render::cameras::layout::shader_frame as frame;
use serde_json::{json, Value};

impl World {
    pub(crate) fn audit(&self, actors: &Actors) -> Value {
        let [snow, sheets, drops, mist, splashes] = self.weather.counts();
        let [triangles, bolts, arms] = self.arcs.counts();
        let [blur, heat] = self.distortion.counts();
        let [hot, smoke, arc_triangles] = self.destruction.counts();
        let [nozzles, combustion, fumes, embers] = self.jetpacks.counts();
        let [sprites, tracers] = self.particles.as_ref().map_or([0; 2], |p| p.counts());
        let shells = &self.shields.shells;
        let [moved, distant] = self.placements.counts();
        let (motion, ambiguous) = actors.motion_counts();
        let [regions, local, shadow] = self.sun.counts();
        let [cards, vents, wisps] = self.atmosphere.counts();
        let [streaks, flares] = self.sniper.counts();
        let mut texture_formats = std::collections::BTreeMap::new();
        let mut far_indices = [0usize; 2];
        let mut texture_count = 0;
        let mut compressed = 0;
        let mut mip_count = 0;
        let mut compressed_mips = 0;
        if let Some(resident) = &self.resident {
            for mesh in resident.meshes[1][super::SOLID]
                .iter()
                .filter(|m| m.key.overview())
            {
                far_indices[0] += mesh.count as usize;
                far_indices[1] += mesh.reduced.as_ref().map_or(mesh.count, |r| r.1) as usize;
            }
            for view in &resident.materials.images {
                let image = view.texture();
                let format = image.format();
                *texture_formats
                    .entry(format!("{format:?}"))
                    .or_insert(0usize) += 1;
                texture_count += 1;
                mip_count += image.mip_level_count();
                if format.is_compressed() {
                    compressed += 1;
                    compressed_mips += image.mip_level_count();
                }
            }
        }
        let far_size = self.presentation.map(|frame| {
            crate::scene::far_extent(
                frame.input.map(|v| v as i32),
                frame.output.map(|v| v as i32),
                self.options.reduced_far,
            )
        });
        json!({
            "distant": {
                "reduced":self.options.reduced_far, "size": far_size,
                "fullIndices":far_indices[0], "reducedIndices":far_indices[1],
            },
            "textures": {
                "count":texture_count, "formats":texture_formats, "compressed":compressed,
                "levels":mip_count, "compressedLevels":compressed_mips,
            },
            "mapLights": {"regions": regions, "local": local, "shadowRegion": shadow, "lamps": self.lamps.active_sources()},
            "atmosphere": {"cards": cards, "steamVolumes": vents, "wisps": wisps,
                "rollingDust": self.atmosphere.rolling_dust()},
            "sniper": {"streaks": streaks, "flares": flares},
            "placements": {"moving": moved, "distant": distant},
            "actors": {
                "admitted": actors.enabled(),
                "missingGeometry": actors.missing_geometry,
                "missingTextures": actors.missing_textures,
                "unknownSamplers": actors.unknown_samplers,
                "motionNamespaces": motion,
                "ambiguousMotion": ambiguous,
                "badPalette": actors.bad_palette,
                "colorDraws": actors.draws.iter().filter(|d| !d.shadow_only).count(),
                "shadowOnly": actors.draws.iter().filter(|d| d.shadow_only).count(),
                "viewDraws": actors.draws.iter().filter(|d| d.view).count(),
                "shipDraws": actors.draws.iter().filter(|d| d.far).count(),
                "specularDraws": actors.draws.iter().filter(|d| !d.shadow_only && d.finish.glossy()).count(),
            },
            "weather": {"snow": snow, "sheets": sheets, "drops": drops, "mist": mist, "splashes": splashes},
            "nearFog": self.sun.near_fog(),
            "sunFlare": self.flare.as_ref().is_some_and(|f| f.visible),
            "shafts": self.shafts.count(),
            "traffic": self.traffic.counts(),
            "foliage": self.foliage.counts(),
            "fountains": self.fountains.counts(),
            "water": self.water_frame.audit(),
            "stormDetail": self.storm.as_ref().and_then(|f| f.sky).map(|s| json!({
                "time": s.capture.time, "light": s.light, "bolt": s.bolt,
            })),
            "ocean": self.ocean.is_some(),
            "storm": self.resident.as_ref().and_then(|r| r.storm.as_ref()).is_some_and(super::storm::Resident::active),
            "cables": self.cable_count(),
            "holograms": self.hologram_count(),
            "shields": shells.len(),
            "shieldCenters": shells.iter().map(|s| s.center).collect::<Vec<_>>(),
            "lightning": {"triangles": triangles, "capsules": bolts, "view": arms},
            "destruction": {"hot": hot, "smoke": smoke, "arcTriangles": arc_triangles},
            "jetpacks": {"nozzles": nozzles, "combustion": combustion, "smoke": fumes, "embers": embers},
            "sprites": sprites, "tracers": tracers, "refraction": blur, "heat": heat,
        })
    }

    /// Run after the next publication and before upload. The next normal
    /// frame repopulates every modified list, including dynamic actor draws.
    pub(crate) fn omit_once(&mut self, layer: &str, view: &mut View) -> Result<(), String> {
        self.capture_probe = Some(match layer {
            "actors" => |_, actors| actors.draws.clear(),
            "actorSpecular" => |_, actors| {
                for draw in &mut actors.draws {
                    draw.finish.without_specular();
                }
            },
            "cables" => |w, _| w.begin_tethers(),
            "weather" => |w, _| w.weather = Default::default(),
            "shafts" => |w, _| w.shafts.clear(),
            "traffic" => |w, _| w.traffic.omit(),
            "foliage" => |w, _| w.foliage.omit(),
            "fountains" => |w, _| w.fountains.clear(),
            "storm" => |w, _| {
                if let Some(f) = &mut w.storm {
                    f.sky = None;
                }
            },
            "flatWater" => |w, _| w.skip_flat_water = true,
            "atmosphere" => |w, _| w.atmosphere = Default::default(),
            "flare" => |w, _| {
                if let Some(f) = &mut w.flare {
                    f.visible = false;
                }
            },
            "shields" => |w, _| w.shields.shells.clear(),
            "sprites" => |w, _| {
                if let Some(p) = &mut w.particles {
                    p.omit_sprites();
                }
            },
            "lightning" => |w, _| w.arcs = Default::default(),
            "heat" => |w, _| w.distortion.omit(true),
            "refraction" => |w, _| w.distortion.omit(false),
            "destruction" => |w, _| w.destruction = Default::default(),
            "sniper" => |w, _| w.sniper = Default::default(),
            "jetpacks" => |w, _| w.jetpacks = Default::default(),
            "rollingDust" => |w, _| w.set_rolling_dust(None, &[], &[]),
            "post" => |w, _| w.post = Default::default(),
            "sunlight" => {
                view.values[frame::SUN_COLOR..frame::SUN_COLOR + 3].fill(0.);
                |_, _| {}
            }
            "fog" => {
                view.values[frame::FOG_RANGE..frame::FOG_RANGE + 2].fill(0.);
                |w, _| w.sun.omit_near_fog()
            }
            _ => return Err(format!("unknown diagnostic layer {layer:?}")),
        });
        Ok(())
    }
}
