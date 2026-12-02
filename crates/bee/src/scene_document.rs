mod v1;

#[cfg(test)]
mod tests;

use crate::project::SceneContent;
use bee_renderer::{Edge, FlowState, ModuleGraph, ModuleKind};
use bee_scene::{Camera, Environment, RenderSettings, Scene, WorldState};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, Serialize)]
pub struct SceneDocument {
    pub scene: Scene,
    pub start_camera: Camera,
    pub render: RenderSettings,
    pub applied_flow: ModuleGraph,
    pub draft_flow: ModuleGraph,
}

impl SceneDocument {
    pub fn blank() -> Self {
        let mut graph = ModuleGraph::default();
        let raster = graph.add_node(ModuleKind::Rasterization);
        let tone = graph.add_node(ModuleKind::ToneMapping);
        let output = graph.add_node(ModuleKind::Output);
        for (index, id) in [raster, tone, output].into_iter().enumerate() {
            graph.node_mut(id).unwrap().position = Some([index as f32 * 190.0, 40.0]);
        }
        graph.connect(Edge::new(raster, "color", tone, "color"));
        graph.connect(Edge::new(tone, "display", output, "display"));
        let mut scene = Scene::default();
        scene
            .set_environment(Environment::Constant([0.03; 3]))
            .unwrap();
        Self {
            scene,
            start_camera: Camera::default(),
            render: RenderSettings::default(),
            draft_flow: graph.clone(),
            applied_flow: graph,
        }
    }

    pub fn builtin() -> Self {
        Self {
            scene: Scene::builtin(),
            ..Self::blank()
        }
    }

    pub fn world(&self) -> bee_scene::Result<WorldState> {
        let mut world = WorldState::new(self.scene.clone());
        world.set_camera(self.start_camera)?;
        world.set_render_settings(self.render)?;
        Ok(world)
    }

    pub fn flow(&self) -> bee_renderer::Result<FlowState> {
        FlowState::from_saved(self.applied_flow.clone(), self.draft_flow.clone())
    }
}

impl SceneContent for SceneDocument {
    fn validate(&self) -> Result<(), String> {
        self.start_camera
            .matrices(1.0)
            .map_err(|error| format!("invalid start camera: {error}"))?;
        if self.render.max_path_bounces == 0 {
            return Err("invalid render parameters: zero path bounce limit".into());
        }
        self.applied_flow
            .validate_draft_data()
            .and_then(|()| self.applied_flow.validate_builtin())
            .map_err(|error| format!("invalid applied flow: {error}"))?;
        self.draft_flow
            .validate_draft_data()
            .map_err(|error| format!("invalid flow draft: {error}"))
    }

    fn migrate_v1(content: serde_json::Value) -> Result<Self, String> {
        serde_json::from_value::<v1::Document>(content)
            .map_err(|error| error.to_string())?
            .migrate()
    }
}
