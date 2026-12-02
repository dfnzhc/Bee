use super::{
    button, command, status, Editor, Level, BG_ELEVATED, BG_GUTTER, BG_RECESSED, BORDER_SUBTLE,
    BORDER_WIDGET, TEXT_STRONG,
};
use bee_renderer::{Edge, ModuleGraph, ModuleKind, ModuleParams, NodeId, PortDesc, PortType};
use egui::{epaint::Shadow, pos2, Color32, CornerRadius, Frame, Margin, Pos2, Stroke, Ui};
use egui_snarl::{
    ui::{PinInfo, PinPlacement, SnarlPin, SnarlStyle, SnarlViewer, SnarlWidget},
    InPin, InPinId, NodeId as CanvasId, OutPin, OutPinId, Snarl,
};
use std::collections::BTreeMap;

pub(super) type Canvas = Snarl<Node>;

pub(super) struct Node {
    id: NodeId,
    inputs: Vec<Pin>,
    outputs: Vec<Pin>,
}

struct Pin {
    name: String,
    kind: Option<PortType>,
}

impl Node {
    fn new(id: NodeId, kind: &ModuleKind) -> Self {
        let pins = |ports: &[PortDesc]| {
            ports
                .iter()
                .map(|port| Pin {
                    name: port.name.into(),
                    kind: Some(port.port_type),
                })
                .collect()
        };
        let (inputs, outputs) = kind.builtin_ports().unwrap();
        Self {
            id,
            inputs: pins(inputs),
            outputs: pins(outputs),
        }
    }
}

fn pin_index(pins: &mut Vec<Pin>, name: &str) -> usize {
    if let Some(index) = pins.iter().position(|pin| pin.name == name) {
        index
    } else {
        // 即使保存的草稿引用不存在的端口，也要显示连线供修正。
        pins.push(Pin {
            name: name.to_owned(),
            kind: None,
        });
        pins.len() - 1
    }
}

fn canvas_from(graph: &ModuleGraph) -> Canvas {
    let mut canvas = Canvas::new();
    let ids: BTreeMap<_, _> = graph
        .nodes()
        .enumerate()
        .map(|(index, (id, kind))| {
            let [x, y] = graph
                .node(id)
                .unwrap()
                .position
                .unwrap_or([index as f32 * 190.0, 40.0]);
            (id, canvas.insert_node(pos2(x, y), Node::new(id, kind)))
        })
        .collect();
    for edge in graph.edges() {
        let from = ids[&edge.from_node];
        let to = ids[&edge.to_node];
        let output = pin_index(&mut canvas[from].outputs, &edge.from_port);
        let input = pin_index(&mut canvas[to].inputs, &edge.to_port);
        canvas.connect(OutPinId { node: from, output }, InPinId { node: to, input });
    }
    canvas
}

fn kinds() -> [(ModuleKind, &'static str); 4] {
    [
        (ModuleKind::Rasterization, "Raster"),
        (ModuleKind::PathTracing, "Path tracing"),
        (ModuleKind::ToneMapping, "Tone Mapping"),
        (ModuleKind::Output, "Output"),
    ]
}

pub(super) fn source(graph: &ModuleGraph) -> Option<NodeId> {
    let output = graph
        .nodes()
        .find(|(_, kind)| **kind == ModuleKind::Output)?
        .0;
    let tone = graph
        .edges()
        .iter()
        .find(|edge| edge.to_node == output && edge.to_port == "display")?
        .from_node;
    let source = graph
        .edges()
        .iter()
        .find(|edge| edge.to_node == tone && edge.to_port == "color")?
        .from_node;
    matches!(
        graph.node(source)?.kind,
        ModuleKind::Rasterization | ModuleKind::PathTracing
    )
    .then_some(source)
}

impl Editor {
    pub(super) fn select_source(&mut self, kind: ModuleKind) {
        let flow = &mut self.session.as_mut().unwrap().content.flow;
        let draft = flow.draft_mut();
        if let Some(id) = source(draft) {
            let result = draft.set_kind(id, kind).map_err(|error| error.to_string());
            self.report(result);
            self.apply_flow();
        } else {
            self.apply_flow();
        }
    }

    fn apply_flow(&mut self) {
        let result = self.session.as_mut().unwrap().content.flow.apply_builtin();
        if result.is_ok() {
            self.viewport.error = None;
        }
        self.flow_error = result.err().map(|error| error.to_string());
        if let Some(error) = &self.flow_error {
            self.log(Level::Error, format!("Render Flow not applied: {error}"));
        }
    }

    pub(super) fn flow_ui(&mut self, ui: &mut Ui) {
        let session = self.session.as_mut().unwrap();
        let flow = &mut session.content.flow;
        let pending = flow.draft() != flow.applied();
        let incompatible = flow
            .draft()
            .validate_builtin()
            .err()
            .map(|error| error.to_string());
        let graph = flow.draft_mut();
        let canvas = self.flow_canvas.get_or_insert_with(|| canvas_from(graph));
        let mut viewer = Viewer(graph);
        let mut apply = false;
        ui.horizontal_wrapped(|ui| {
            let menu = ui.menu_button("Add Module", |ui| {
                let position = pos2(canvas.nodes().count() as f32 * 64.0, 60.0);
                viewer.add_menu(ui, canvas, position);
            });
            super::focused(ui, menu.response);
            apply = button(ui, "Apply Flow").clicked();
            if let Some(error) = self.flow_error.as_ref().or(incompatible.as_ref()) {
                ui.add(
                    egui::Label::new(status(Level::Error, &format!("Draft not applied: {error}")))
                        .truncate(),
                )
                .on_hover_text(error);
            } else if pending {
                ui.label(status(Level::Warning, "Draft not applied"));
            } else {
                ui.label("Applied");
            }
        });
        let before: BTreeMap<_, _> = canvas
            .nodes_pos()
            .map(|(pos, node)| (node.id, pos))
            .collect();
        let id = egui::Id::unique((
            "render-flow",
            session.project.root(),
            session.content.saved.id(),
        ));
        SnarlWidget::new()
            .id(id)
            .style(snarl_style())
            .show(canvas, &mut viewer, ui);
        for (pos, node) in canvas.nodes_pos() {
            if before.get(&node.id).is_some_and(|old| *old != pos) {
                graph.node_mut(node.id).unwrap().position = Some([pos.x, pos.y]);
            }
        }
        if apply {
            self.apply_flow();
        }
    }
}

struct Viewer<'a>(&'a mut ModuleGraph);

impl Viewer<'_> {
    fn add_menu(&mut self, ui: &mut Ui, canvas: &mut Canvas, position: Pos2) {
        for (kind, label) in kinds() {
            if command(ui, label) {
                let id = self.0.add_node(kind.clone());
                self.0.node_mut(id).unwrap().position = Some([position.x, position.y]);
                canvas.insert_node(position, Node::new(id, &kind));
            }
        }
    }
}

fn snarl_style() -> SnarlStyle {
    let node_frame = Frame {
        inner_margin: Margin::same(6),
        outer_margin: Margin::ZERO,
        corner_radius: CornerRadius::same(4),
        shadow: Shadow {
            offset: [0, 4],
            blur: 10,
            spread: 0,
            color: Color32::from_black_alpha(110),
        },
        fill: BG_ELEVATED,
        stroke: Stroke::new(1.0, BORDER_WIDGET),
    };
    SnarlStyle {
        node_frame: Some(node_frame),
        bg_frame: Some(Frame {
            inner_margin: Margin::ZERO,
            outer_margin: Margin::ZERO,
            corner_radius: CornerRadius::ZERO,
            shadow: Shadow::NONE,
            fill: BG_RECESSED,
            stroke: Stroke::new(1.0, BORDER_SUBTLE),
        }),
        bg_pattern_stroke: Some(Stroke::new(1.0, Color32::from_gray(34))),
        pin_placement: Some(PinPlacement::Edge),
        pin_size: Some(8.0),
        pin_stroke: Some(Stroke::new(1.0, BG_GUTTER)),
        wire_width: Some(2.2),
        ..SnarlStyle::new()
    }
}

fn show_pin(ui: &mut Ui, pin: &Pin) -> PinInfo {
    let color = match pin.kind {
        Some(PortType::LinearSceneColor) => Color32::from_rgb(92, 178, 255),
        Some(PortType::DisplayColor) => Color32::from_rgb(98, 214, 156),
        Some(PortType::Depth) => Color32::from_rgb(235, 172, 96),
        Some(_) => Color32::from_gray(196),
        None => Level::Error.color(),
    };
    ui.label(&pin.name);
    PinInfo::circle().with_fill(color)
}

fn edge(from: OutPinId, to: InPinId, canvas: &Canvas) -> Edge {
    Edge::new(
        canvas[from.node].id,
        &canvas[from.node].outputs[from.output].name,
        canvas[to.node].id,
        &canvas[to.node].inputs[to.input].name,
    )
}

impl SnarlViewer<Node> for Viewer<'_> {
    fn title(&mut self, node: &Node) -> String {
        let kind = &self.0.node(node.id).unwrap().kind;
        let label = kinds()
            .into_iter()
            .find(|(candidate, _)| candidate == kind)
            .unwrap()
            .1;
        format!("{label} #{}", node.id.0)
    }

    fn header_frame(
        &mut self,
        default: Frame,
        node: CanvasId,
        _: &[InPin],
        _: &[OutPin],
        canvas: &Snarl<Node>,
    ) -> Frame {
        let fill = match self.0.node(canvas[node].id).unwrap().kind {
            ModuleKind::Rasterization => Color32::from_rgb(43, 82, 128),
            ModuleKind::PathTracing => Color32::from_rgb(38, 92, 98),
            ModuleKind::ToneMapping => Color32::from_rgb(84, 62, 108),
            ModuleKind::Output => Color32::from_rgb(108, 52, 58),
            ModuleKind::Custom(_) => Color32::from_gray(64),
        };
        let collapsed = canvas.get_node_info(node).is_some_and(|info| !info.open);
        default
            .fill(fill)
            .shadow(Shadow::NONE)
            .corner_radius(if collapsed {
                CornerRadius::same(4)
            } else {
                CornerRadius {
                    nw: 4,
                    ne: 4,
                    sw: 0,
                    se: 0,
                }
            })
    }

    fn show_header(
        &mut self,
        node: CanvasId,
        _: &[InPin],
        _: &[OutPin],
        ui: &mut Ui,
        canvas: &mut Canvas,
    ) {
        ui.label(
            egui::RichText::new(self.title(&canvas[node]))
                .strong()
                .color(TEXT_STRONG),
        );
    }

    fn inputs(&mut self, node: &Node) -> usize {
        node.inputs.len()
    }
    fn outputs(&mut self, node: &Node) -> usize {
        node.outputs.len()
    }

    fn show_input(
        &mut self,
        pin: &InPin,
        ui: &mut Ui,
        canvas: &mut Canvas,
    ) -> impl SnarlPin + 'static {
        show_pin(ui, &canvas[pin.id.node].inputs[pin.id.input])
    }

    fn show_output(
        &mut self,
        pin: &OutPin,
        ui: &mut Ui,
        canvas: &mut Canvas,
    ) -> impl SnarlPin + 'static {
        show_pin(ui, &canvas[pin.id.node].outputs[pin.id.output])
    }

    fn has_body(&mut self, node: &Node) -> bool {
        self.0.node(node.id).unwrap().kind == ModuleKind::ToneMapping
    }

    fn show_body(
        &mut self,
        id: CanvasId,
        _: &[InPin],
        _: &[OutPin],
        ui: &mut Ui,
        canvas: &mut Canvas,
    ) {
        let params = &mut self.0.node_mut(canvas[id].id).unwrap().params;
        let mut exposure = match *params {
            ModuleParams::None => 0.0,
            ModuleParams::ToneMapping { exposure_ev }
            | ModuleParams::LegacyToneMapping { exposure_ev } => exposure_ev,
        };
        let response = ui.add(
            egui::DragValue::new(&mut exposure)
                .speed(0.05)
                .prefix("EV "),
        );
        if super::focused(ui, response).changed() && exposure.is_finite() {
            *params = ModuleParams::ToneMapping {
                exposure_ev: exposure,
            };
        }
    }

    fn has_graph_menu(&mut self, _: Pos2, _: &mut Canvas) -> bool {
        true
    }
    fn has_node_menu(&mut self, _: &Node) -> bool {
        true
    }

    fn show_graph_menu(&mut self, pos: Pos2, ui: &mut Ui, canvas: &mut Canvas) {
        self.add_menu(ui, canvas, pos);
    }

    fn show_node_menu(
        &mut self,
        id: CanvasId,
        _: &[InPin],
        _: &[OutPin],
        ui: &mut Ui,
        canvas: &mut Canvas,
    ) {
        if command(ui, "Remove Module") {
            self.0.remove_node(canvas.remove_node(id).id);
        }
    }

    fn connect(&mut self, from: &OutPin, to: &InPin, canvas: &mut Canvas) {
        let wire = edge(from.id, to.id, canvas);
        self.0.disconnect(wire.to_node, &wire.to_port);
        self.0.connect(wire);
        canvas.drop_inputs(to.id);
        canvas.connect(from.id, to.id);
    }

    fn disconnect(&mut self, from: &OutPin, to: &InPin, canvas: &mut Canvas) {
        self.0.disconnect_edge(&edge(from.id, to.id, canvas));
        canvas.disconnect(from.id, to.id);
    }

    fn drop_inputs(&mut self, pin: &InPin, canvas: &mut Canvas) {
        for &output in &pin.remotes {
            self.0.disconnect_edge(&edge(output, pin.id, canvas));
        }
        canvas.drop_inputs(pin.id);
    }

    fn drop_outputs(&mut self, pin: &OutPin, canvas: &mut Canvas) {
        for &input in &pin.remotes {
            self.0.disconnect_edge(&edge(pin.id, input, canvas));
        }
        canvas.drop_outputs(pin.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_ports_and_invalid_saved_connections_remain_editable() {
        let mut flow = crate::scene_document::SceneDocument::blank()
            .flow()
            .unwrap();
        let valid = flow.applied().clone();
        let [raster, tone, output] = valid
            .nodes()
            .map(|(id, _)| id)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        flow.draft_mut()
            .connect(Edge::new(raster, "unused", output, "display"));
        let mut canvas = canvas_from(flow.draft());
        assert_eq!(canvas.wires().count(), 3);
        assert!(flow.apply_builtin().is_err());
        assert_eq!(flow.applied(), &valid);
        let (from, to) = canvas.wires().find(|(from, _)| from.output == 1).unwrap();
        let pin_out = canvas.out_pin(from);
        let pin_in = canvas.in_pin(to);
        Viewer(flow.draft_mut()).disconnect(&pin_out, &pin_in, &mut canvas);
        let from = canvas
            .node_ids()
            .find(|(_, node)| node.id == tone)
            .unwrap()
            .0;
        let pin_out = canvas.out_pin(OutPinId {
            node: from,
            output: 0,
        });
        let pin_in = canvas.in_pin(to);
        Viewer(flow.draft_mut()).connect(&pin_out, &pin_in, &mut canvas);
        flow.draft_mut().node_mut(tone).unwrap().params =
            ModuleParams::ToneMapping { exposure_ev: 1.5 };
        flow.apply_builtin().unwrap();
        assert_eq!(
            flow.applied().node(tone).unwrap().params,
            ModuleParams::ToneMapping { exposure_ev: 1.5 }
        );
    }
}
