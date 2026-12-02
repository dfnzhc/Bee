use super::*;
use bee_renderer::{ModuleParams, NodeId};
use bee_scene::{
    IndexBuffer, Instance, Light, Material, Mesh, Point3, Transform3, Vector3, Vertex,
};
use std::collections::HashSet;

#[derive(Deserialize)]
pub(super) struct Document {
    scene: SceneV1,
    start_camera: CameraV1,
    render: RenderSettings,
    applied_flow: FlowV1,
    draft_flow: FlowV1,
}

#[derive(Deserialize)]
struct SceneV1 {
    geometries: Vec<Geometry>,
    instances: Vec<InstanceV1>,
    materials: Vec<Diffuse>,
    lights: Vec<PointLight>,
    environment: [f32; 3],
}

#[derive(Deserialize)]
struct Geometry {
    vertices: Vec<VertexV1>,
    indices: Vec<u32>,
}

#[derive(Deserialize)]
struct VertexV1 {
    position: Point3,
    normal: Vector3,
}

#[derive(Deserialize)]
struct InstanceV1 {
    geometry: usize,
    material: usize,
    transform: Transform3,
}

#[derive(Deserialize)]
struct Diffuse {
    albedo: [f32; 3],
}

#[derive(Deserialize)]
struct PointLight {
    position: Point3,
    intensity: [f32; 3],
}

#[derive(Deserialize)]
struct CameraV1 {
    target: Point3,
    yaw: f32,
    pitch: f32,
    distance: f32,
    vertical_fov: f32,
    near: f32,
    far: f32,
}

#[derive(Deserialize)]
struct FlowV1 {
    nodes: Vec<Option<Module>>,
    connections: Vec<(usize, usize)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Module {
    Rasterization,
    PathTracing,
    ToneMapping { exposure_ev: f32 },
    ViewportOutput,
}

impl Document {
    pub fn migrate(self) -> Result<SceneDocument, String> {
        if self.render.max_path_bounces < 2 {
            return Err("invalid version 1 render parameters".into());
        }
        Ok(SceneDocument {
            scene: self.scene.migrate().map_err(|error| error.to_string())?,
            start_camera: self.start_camera.migrate()?,
            render: self.render,
            applied_flow: self.applied_flow.migrate()?,
            draft_flow: self.draft_flow.migrate()?,
        })
    }
}

impl SceneV1 {
    fn migrate(self) -> bee_scene::Result<Scene> {
        let mut scene = Scene::default();
        let meshes = self
            .geometries
            .into_iter()
            .map(|mesh| {
                scene.add_mesh(Mesh {
                    vertices: mesh.vertices.into_iter().map(VertexV1::migrate).collect(),
                    indices: IndexBuffer::U32(mesh.indices.into()),
                })
            })
            .collect::<bee_scene::Result<Vec<_>>>()?;
        let materials = self
            .materials
            .into_iter()
            .map(|material| {
                let [r, g, b] = material.albedo;
                scene.add_material(Material {
                    base_color: [r, g, b, 1.0],
                    roughness: 1.0,
                    double_sided: true,
                    ..Default::default()
                })
            })
            .collect::<bee_scene::Result<Vec<_>>>()?;
        for item in self.instances {
            let mesh = *meshes
                .get(item.geometry)
                .ok_or(bee_scene::Error::Missing("instance mesh"))?;
            let material = *materials
                .get(item.material)
                .ok_or(bee_scene::Error::Missing("instance material"))?;
            scene.add_instance(Instance {
                mesh,
                material,
                transform: item.transform,
            })?;
        }
        for light in self.lights {
            scene.add_light(Light::Point {
                position: light.position.to_array(),
                intensity: light.intensity,
            })?;
        }
        scene.set_environment(Environment::Constant(self.environment))?;
        Ok(scene)
    }
}

impl VertexV1 {
    fn migrate(self) -> Vertex {
        let normal = self.normal;
        let axis = if normal.x.abs() < normal.z.abs() {
            Vector3::new(1.0, 0.0, 0.0)
        } else {
            Vector3::new(0.0, 0.0, 1.0)
        };
        let scale = normal.x.abs().max(normal.y.abs()).max(normal.z.abs());
        let tangent = (normal / scale).cross(axis).normalize();
        Vertex {
            position: self.position.to_array(),
            normal: normal.to_array(),
            uv: [0.0; 2],
            tangent: [tangent.x, tangent.y, tangent.z, 1.0],
        }
    }
}

fn ports(source: &ModuleKind, target: &ModuleKind) -> (&'static str, &'static str) {
    let output = source.builtin_ports().unwrap().1.first();
    let input = target.builtin_ports().unwrap().0.first();
    (
        output.map_or("display", |port| port.name),
        input.map_or("color", |port| port.name),
    )
}

impl CameraV1 {
    fn migrate(self) -> Result<Camera, String> {
        if !self.distance.is_finite() || self.distance <= 0.0 {
            return Err("invalid version 1 start camera distance".into());
        }
        let horizontal = self.distance * self.pitch.cos();
        Ok(Camera {
            eye: self.target
                + Vector3::new(
                    horizontal * self.yaw.sin(),
                    self.distance * self.pitch.sin(),
                    horizontal * self.yaw.cos(),
                ),
            target: self.target,
            fov_y: self.vertical_fov,
            near: self.near,
            far: self.far,
            ..Camera::default()
        })
    }
}

impl FlowV1 {
    fn migrate(self) -> Result<ModuleGraph, String> {
        let mut graph = ModuleGraph::default();
        let ids: Vec<_> = self
            .nodes
            .into_iter()
            .enumerate()
            .map(|(index, module)| {
                module.map(|module| {
                    let (kind, params) = match module {
                        Module::Rasterization => (ModuleKind::Rasterization, ModuleParams::None),
                        Module::PathTracing => (ModuleKind::PathTracing, ModuleParams::None),
                        Module::ToneMapping { exposure_ev } => (
                            ModuleKind::ToneMapping,
                            if (-126.0..=126.0).contains(&exposure_ev) {
                                ModuleParams::ToneMapping { exposure_ev }
                            } else {
                                ModuleParams::LegacyToneMapping { exposure_ev }
                            },
                        ),
                        Module::ViewportOutput => (ModuleKind::Output, ModuleParams::None),
                    };
                    let id = graph.add_node(kind);
                    let node = graph.node_mut(id).unwrap();
                    node.params = params;
                    node.position = Some([index as f32 * 190.0, 40.0]);
                    id
                })
            })
            .collect();
        let id = |index: usize| -> Result<NodeId, String> {
            ids.get(index)
                .copied()
                .flatten()
                .ok_or_else(|| format!("version 1 flow refers to a missing module {index}"))
        };
        let mut occupied = HashSet::new();
        for (from, to) in self.connections {
            let (source, target) = (id(from)?, id(to)?);
            if !occupied.insert(target) {
                return Err(format!(
                    "version 1 node {to} has multiple input connections"
                ));
            }
            let (output, input) = ports(
                &graph.node(source).unwrap().kind,
                &graph.node(target).unwrap().kind,
            );
            graph.connect(Edge::new(source, output, target, input));
        }
        Ok(graph)
    }
}
