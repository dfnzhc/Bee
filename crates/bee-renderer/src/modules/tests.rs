use super::*;
use bee_rg::{mock::MockDevice, ExecuteOptions, GraphCompiler, GraphExecutor, TextureAccess};
use bee_rhi::{LoadOp, MemoryLocation, PipelineStage, QueueType, TextureDesc, TextureUsage};
use bee_scene::{DisplaySettings, WorldState};

const COLOR: PortDesc = PortDesc::required("color", PortType::LinearSceneColor);
const NORMAL: PortDesc = PortDesc::required("normal", PortType::Normal);
const DISPLAY: PortDesc = PortDesc::required("display", PortType::DisplayColor);

struct Module {
    inputs: &'static [PortDesc],
    outputs: &'static [PortDesc],
}

impl RenderModule<MockDevice> for Module {
    fn inputs(&self) -> &[PortDesc] {
        self.inputs
    }
    fn outputs(&self) -> &[PortDesc] {
        self.outputs
    }

    fn record_into_graph(
        &mut self,
        ctx: &mut ModuleBuildContext<'_, '_, MockDevice>,
    ) -> Result<PortValues> {
        let pass = ctx
            .graph
            .add_pass(format!("node {}", ctx.node.0), QueueType::Graphics, false);
        for &value in ctx.inputs.values() {
            let PortValue::Texture(texture) = value else {
                unreachable!()
            };
            ctx.graph.read_texture(
                pass,
                texture,
                TextureAccess::Sampled(PipelineStage::FRAGMENT_SHADER),
            )?;
        }
        let mut outputs = PortValues::new();
        for output in self.outputs {
            let texture = ctx.graph.texture(
                output.name,
                TextureDesc {
                    extent: ctx.frame.extent,
                    mips: 1,
                    layers: 1,
                    format: Format::Rgba8Unorm,
                    usage: TextureUsage::empty(),
                    location: MemoryLocation::GpuOnly,
                },
            );
            let value = ctx.graph.write_texture(
                pass,
                texture,
                TextureAccess::ColorAttachment {
                    load: LoadOp::Clear([ctx.frame.world.display.exposure_ev, 0.0, 0.0, 1.0]),
                    blend: false,
                },
            )?;
            outputs.insert(output.name.into(), PortValue::Texture(value));
        }
        Ok(outputs)
    }
}

fn custom(name: &str) -> ModuleKind {
    ModuleKind::Custom(name.into())
}

fn fixture() -> (ModuleGraph, ModuleRegistry<MockDevice>, [NodeId; 6]) {
    let mut registry = ModuleRegistry::default();
    for (kind, inputs, outputs) in [
        (ModuleKind::Rasterization, &[][..], &[COLOR, NORMAL][..]),
        (ModuleKind::PathTracing, &[][..], &[COLOR, NORMAL][..]),
        (custom("left"), &[COLOR][..], &[COLOR][..]),
        (custom("right"), &[NORMAL][..], &[NORMAL][..]),
        (custom("merge"), &[COLOR, NORMAL][..], &[DISPLAY][..]),
    ] {
        registry.register(kind, Module { inputs, outputs }).unwrap();
    }
    let mut graph = ModuleGraph::default();
    let output = graph.add_node(ModuleKind::Output);
    let merge = graph.add_node(custom("merge"));
    let dangling = graph.add_node(custom("left"));
    let right = graph.add_node(custom("right"));
    let left = graph.add_node(custom("left"));
    let source = graph.add_node(ModuleKind::PathTracing);
    for edge in [
        Edge::new(source, "color", left, "color"),
        Edge::new(source, "color", dangling, "color"),
        Edge::new(source, "normal", right, "normal"),
        Edge::new(left, "color", merge, "color"),
        Edge::new(right, "normal", merge, "normal"),
        Edge::new(merge, "display", output, "display"),
    ] {
        graph.connect(edge);
    }
    (
        graph,
        registry,
        [output, merge, dangling, right, left, source],
    )
}

#[test]
fn lowers_multiport_graph_culls_unused_branch_and_reuses_compilation() {
    let (mut modules, mut registry, [output, merge, dangling, right, left, source]) = fixture();
    assert_eq!(
        modules.topological_order(&registry).unwrap(),
        [source, left, dangling, right, merge, output]
    );
    let mut world = WorldState::default();
    let mut device = MockDevice::new(false);
    let mut executor = GraphExecutor::new(&mut device);
    let mut compiler = GraphCompiler::default();
    for (i, extent) in [[32, 16], [64, 24], [64, 24]].into_iter().enumerate() {
        modules.node_mut(merge).unwrap().position = Some([i as f32, 48.0]);
        world
            .set_display_settings(DisplaySettings {
                exposure_ev: i as f32,
            })
            .unwrap();
        let mut graph = GraphBuilder::new();
        let texture = modules
            .lower(
                &mut registry,
                executor.device_mut(),
                &mut graph,
                ModuleFrame {
                    gpu_scene: None,
                    world: world.snapshot(),
                    frame_slot: 0,
                    extent,
                },
                None,
            )
            .unwrap();
        let finish = graph.add_pass("consume", QueueType::Graphics, true);
        graph
            .read_texture(
                finish,
                texture,
                TextureAccess::Sampled(PipelineStage::FRAGMENT_SHADER),
            )
            .unwrap();
        let names = compiler
            .compile(&graph)
            .unwrap()
            .pass_names()
            .collect::<Vec<_>>();
        assert_eq!(names[0], "node 5");
        assert!(names[1..3].contains(&"node 3") && names[1..3].contains(&"node 4"));
        assert_eq!(names[3..], ["node 1", "consume"]);
        unsafe { executor.execute(&graph, ExecuteOptions::default(), None) }.unwrap();
        assert_eq!(executor.compilation_count(), 1);
    }
}

#[test]
fn tone_node_metadata_round_trips_and_invalid_exposure_keeps_the_applied_graph() {
    let mut device = MockDevice::new(false);
    let mut renderer = crate::Renderer::new(&mut device, None).unwrap();
    let tone = renderer
        .flow()
        .applied()
        .nodes()
        .find(|(_, kind)| **kind == ModuleKind::ToneMapping)
        .unwrap()
        .0;
    let node = renderer.flow_mut().draft_mut().node_mut(tone).unwrap();
    node.position = Some([120.5, -20.0]);
    node.params = ModuleParams::ToneMapping { exposure_ev: 3.0 };
    renderer.apply_flow().unwrap();
    let applied = renderer.flow().applied().clone();
    let mut reloaded: ModuleGraph =
        serde_json::from_str(&serde_json::to_string(&applied).unwrap()).unwrap();
    assert_eq!(reloaded, applied);
    reloaded.next = tone.0;
    assert_ne!(reloaded.add_node(ModuleKind::Rasterization), tone);
    assert_eq!(reloaded.node(tone), applied.node(tone));

    for exposure_ev in [f32::NAN, f32::INFINITY, 128.0] {
        renderer
            .flow_mut()
            .draft_mut()
            .node_mut(tone)
            .unwrap()
            .params = ModuleParams::ToneMapping { exposure_ev };
        assert!(renderer
            .apply_flow()
            .unwrap_err()
            .to_string()
            .contains("invalid exposure_ev"));
        assert_eq!(renderer.flow().applied(), &applied);
    }
}

#[test]
fn invalid_draft_is_transactional_and_ray_fallback_is_temporary() {
    let (graph, registry, [output, merge, _, right, left, source]) = fixture();
    let mut flow = FlowState::new(graph.clone(), &registry).unwrap();
    flow.draft_mut().disconnect(output, "display");
    flow.draft().validate_structure(&registry).unwrap();
    assert!(flow
        .apply(&registry)
        .unwrap_err()
        .to_string()
        .contains("missing required input"));
    assert_ne!(*flow.draft(), graph);
    assert_eq!(*flow.applied(), graph);
    flow.draft_mut()
        .connect(Edge::new(merge, "display", output, "display"));
    flow.draft_mut()
        .connect(Edge::new(source, "normal", left, "color"));
    assert!(flow
        .apply(&registry)
        .unwrap_err()
        .to_string()
        .contains("type mismatch"));
    flow.draft_mut().disconnect(left, "color");
    flow.draft_mut()
        .connect(Edge::new(left, "color", left, "color"));
    assert!(flow
        .apply(&registry)
        .unwrap_err()
        .to_string()
        .contains("cycle"));
    flow.draft_mut()
        .connect(Edge::new(source, "color", left, "color"));
    assert!(flow
        .apply(&registry)
        .unwrap_err()
        .to_string()
        .contains("multiple connections"));
    assert_eq!(*flow.applied(), graph);

    let (runtime, reasons) =
        flow.execution_graph(&RayTracingSupport::Unavailable(vec!["device".into()]));
    assert_eq!(
        reasons,
        [Fallback {
            node: source,
            reasons: vec!["device".into()]
        }]
    );
    assert_eq!(
        runtime.nodes().find(|&(id, _)| id == source).unwrap().1,
        &ModuleKind::Rasterization
    );
    assert_eq!(runtime.edges(), graph.edges());
    assert!(runtime
        .topological_order(&registry)
        .unwrap()
        .contains(&right));
    assert_eq!(*flow.applied(), graph);
}
