use super::workbench::theme::{
    ACCENT, BORDER, CHROME, CONTENT, DISPLAY_PORT, ERROR, ERROR_BG, HOVER, LINEAR_PORT, MUTED,
    PANEL, SELECTED, TEXT, WARNING, WARNING_BG,
};
use crate::Bee;
use bee_renderer::{Module, ModuleGraph, NodeId, PortType, PreparedFlow, RenderFlow};
use gpui::{div, prelude::*, px, rgb, Context, Div, KeyDownEvent, SharedString, Stateful, Window};
use gpui_component::{
    button::Button,
    menu::{DropdownMenu, PopupMenuItem},
    tooltip::Tooltip,
    Icon, IconName, Sizable, StyledExt,
};

pub struct FlowEditor {
    flow: RenderFlow,
    prepared: PreparedFlow,
    preview_reason: Option<String>,
    selected_output: Option<NodeId>,
    error: Option<String>,
}

impl FlowEditor {
    pub(crate) fn new(
        flow: RenderFlow,
        prepared: PreparedFlow,
        preview_reason: Option<String>,
    ) -> Self {
        Self {
            prepared,
            flow,
            preview_reason,
            selected_output: None,
            error: None,
        }
    }

    pub(crate) fn draft(&self) -> &ModuleGraph {
        self.flow.draft()
    }

    #[cfg(test)]
    pub(crate) fn draft_mut(&mut self) -> &mut ModuleGraph {
        self.edit()
    }

    pub fn active(&self) -> &ModuleGraph {
        self.flow.active().expect("the initial flow is valid")
    }

    pub(crate) fn prepared(&self) -> &PreparedFlow {
        &self.prepared
    }

    pub(crate) fn preview_reason(&self) -> Option<&str> {
        self.preview_reason.as_deref()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn select_source(&mut self, module: Module) -> Result<(), String> {
        let graph = self.edit();
        let output = graph
            .nodes()
            .find_map(|(id, node)| (node == Module::ViewportOutput).then_some(id));
        let tone = output.and_then(|output| {
            graph.connections().iter().find_map(|&(from, to)| {
                (to == output && matches!(graph.module(from), Some(Module::ToneMapping { .. })))
                    .then_some(from)
            })
        });
        let Some(tone) = tone else {
            let error = "Connect tone mapping to the viewport output first".to_string();
            self.error = Some(error.clone());
            return Err(error);
        };
        let source = graph
            .nodes()
            .find_map(|(id, node)| (node == module).then_some(id));
        let source = source.unwrap_or_else(|| graph.add(module));
        let result = graph.connect(source, tone);
        self.error = result.as_ref().err().cloned();
        result
    }

    pub fn apply(&mut self, path_unavailable: Option<String>) -> Result<ModuleGraph, String> {
        let result = self.flow.draft().display_source().and_then(|(source, _)| {
            if self.flow.draft().module(source) == Some(Module::PathTracing) {
                if let Some(reason) = path_unavailable {
                    return Err(format!("Path tracing unavailable: {reason}"));
                }
            }
            let prepared = PreparedFlow::prepare(self.flow.draft(), Some(&self.prepared))?;
            self.flow.apply()?;
            self.prepared = prepared;
            self.preview_reason = None;
            Ok(self.active().clone())
        });
        self.error = result.as_ref().err().cloned();
        result
    }

    fn edit(&mut self) -> &mut ModuleGraph {
        self.error = None;
        self.flow.edit()
    }

    pub fn render(&self, cx: &mut Context<Bee>) -> impl IntoElement {
        let draft = self.flow.draft();
        let mut nodes = Vec::new();
        let mut missing_input = None;
        for (id, module) in draft.nodes() {
            let missing = module.input_type().is_some()
                && !draft.connections().iter().any(|&(_, to)| to == id);
            let mut card = div()
                .w(px(216.0))
                .max_w_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(rgb(if missing { WARNING } else { BORDER }))
                .bg(rgb(PANEL))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .pb_1()
                        .border_b_1()
                        .border_color(rgb(BORDER))
                        .child(
                            Icon::new(module_icon(module))
                                .xsmall()
                                .text_color(rgb(MUTED)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .font_semibold()
                                .min_w_0()
                                .text_ellipsis()
                                .child(module.label()),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(rgb(MUTED))
                                .child(format!("#{:02}", id.index())),
                        )
                        .child(
                            button(
                                cx,
                                format!("flow-remove-{}", id.index()),
                                Icon::new(IconName::Close).xsmall(),
                                move |view, _, cx| {
                                    if view.viewport.flow.selected_output == Some(id) {
                                        view.viewport.flow.selected_output = None;
                                    }
                                    view.viewport.flow.edit().remove(id);
                                    cx.notify();
                                },
                            )
                            .bg(rgb(PANEL))
                            .border_color(rgb(PANEL))
                            .tooltip(|window, cx| Tooltip::new("Remove node").build(window, cx)),
                        ),
                );
            if let Some(input) = module.input_type() {
                let source = draft
                    .connections()
                    .iter()
                    .find(|&&(_, target)| target == id)
                    .and_then(|&(source, _)| draft.module(source).map(|module| (source, module)));
                if missing {
                    missing_input.get_or_insert((id, module, input));
                }
                let connection = source.map_or_else(
                    || "Required input is unconnected".to_string(),
                    |(source, module)| format!("From {} #{:02}", module.label(), source.index()),
                );
                let port = button(
                    cx,
                    format!("flow-input-{}", id.index()),
                    port_label("Input", input).child(
                        div()
                            .min_w_0()
                            .text_ellipsis()
                            .text_color(rgb(if source.is_some() { MUTED } else { WARNING }))
                            .text_size(px(11.0))
                            .child(connection),
                    ),
                    move |view, _, cx| {
                        let editor = &mut view.viewport.flow;
                        if let Some(source) = editor.selected_output.take() {
                            editor.error = editor.edit().connect(source, id).err();
                        } else {
                            editor.error = Some("Select an output port first".into());
                        }
                        if let Some(error) = editor.error() {
                            eprintln!("Render Flow: {error}");
                            view.console.sender.send(
                                bee_vulkan::DiagnosticLevel::Error,
                                "Render Flow",
                                error.to_owned(),
                            );
                        }
                        cx.notify();
                    },
                )
                .flex_1()
                .min_w_0();
                card = card.child(div().flex().items_start().gap_1().child(port).when(
                    source.is_some(),
                    |row| {
                        row.child(
                            button(
                                cx,
                                format!("flow-disconnect-{}", id.index()),
                                Icon::new(IconName::Close).xsmall(),
                                move |view, _, cx| {
                                    view.viewport.flow.edit().disconnect(id);
                                    cx.notify();
                                },
                            )
                            .flex_shrink_0()
                            .px_1()
                            .tooltip(|window, cx| {
                                Tooltip::new("Disconnect input").build(window, cx)
                            }),
                        )
                    },
                ));
            }
            if let Some(output) = module.output_type() {
                let selected = self.selected_output == Some(id);
                card = card.child(
                    button(
                        cx,
                        format!("flow-output-{}", id.index()),
                        port_label("Output", output)
                            .when(selected, |label| label.child("Selected")),
                        move |view, _, cx| {
                            view.viewport.flow.selected_output = Some(id);
                            view.viewport.flow.error = None;
                            cx.notify();
                        },
                    )
                    .when(selected, |button| button.bg(rgb(SELECTED))),
                );
            }
            if let Module::ToneMapping { exposure_ev } = module {
                card = card.child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .pt_1()
                        .child(button(
                            cx,
                            format!("flow-exposure-down-{}", id.index()),
                            "−",
                            move |view, _, cx| {
                                if let Some(Module::ToneMapping { exposure_ev }) =
                                    view.viewport.flow.edit().module_mut(id)
                                {
                                    *exposure_ev -= 0.5;
                                }
                                cx.notify();
                            },
                        ))
                        .child(
                            div()
                                .text_color(rgb(MUTED))
                                .child(format!("Exposure {exposure_ev:.1} EV")),
                        )
                        .child(button(
                            cx,
                            format!("flow-exposure-up-{}", id.index()),
                            "+",
                            move |view, _, cx| {
                                if let Some(Module::ToneMapping { exposure_ev }) =
                                    view.viewport.flow.edit().module_mut(id)
                                {
                                    *exposure_ev += 0.5;
                                }
                                cx.notify();
                            },
                        )),
                );
            }
            nodes.push(card);
        }
        let (status, color, fill) = if !self.flow.is_applied() {
            ("Draft not applied", WARNING, WARNING_BG)
        } else if self.preview_reason.is_some() {
            ("Raster preview", WARNING, WARNING_BG)
        } else {
            ("Applied", TEXT, SELECTED)
        };
        let mode = if self.prepared.source() == Module::PathTracing {
            "Path tracing"
        } else {
            "Raster"
        };
        let view = cx.weak_entity();
        let add = Button::new("flow-add-node")
            .debug_selector(|| "flow-add-node".into())
            .small()
            .icon(IconName::Plus)
            .label("Add node")
            .dropdown_menu(move |menu, _, _| {
                [
                    ("flow-add-raster", Module::Rasterization),
                    ("flow-add-path", Module::PathTracing),
                    ("flow-add-tone", Module::ToneMapping { exposure_ev: 0.0 }),
                    ("flow-add-output", Module::ViewportOutput),
                ]
                .into_iter()
                .fold(menu, |menu, (id, module)| {
                    let view = view.clone();
                    menu.item(
                        PopupMenuItem::element(move |_, _| {
                            div()
                                .id(id)
                                .debug_selector(move || id.into())
                                .child(module.label())
                        })
                        .on_click(move |_, _, cx| {
                            let _ = view.update(cx, |view, cx| {
                                view.viewport.flow.edit().add(module);
                                cx.notify();
                            });
                        }),
                    )
                })
            });
        let apply = button(cx, "flow-apply".into(), "Apply flow", |view, window, cx| {
            view.viewport.apply_flow(&mut view.state, window, cx);
        });
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(CONTENT))
            .text_size(px(12.0))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .flex_shrink_0()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(CHROME))
                    .child(
                        div()
                            .debug_selector(|| "flow-status".into())
                            .rounded_sm()
                            .px_2()
                            .py_0p5()
                            .bg(rgb(fill))
                            .text_color(rgb(color))
                            .child(status),
                    )
                    .child(
                        div()
                            .text_color(rgb(MUTED))
                            .child(format!("Viewport using {mode}")),
                    )
                    .child(div().flex_1())
                    .child(add)
                    .child(apply),
            )
            .child(
                div()
                    .id("flow-cards")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_start()
                            .gap_4()
                            .p_3()
                            .children(nodes),
                    ),
            )
            .when_some(self.error.clone(), |flow, error| {
                flow.child(
                    div()
                        .debug_selector(|| "flow-error".into())
                        .flex()
                        .items_start()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .bg(rgb(ERROR_BG))
                        .text_color(rgb(ERROR))
                        .child(Icon::new(IconName::TriangleAlert).xsmall())
                        .child(format!(
                            "{error}. The viewport still uses the last applied flow."
                        )),
                )
            })
            .when_some(missing_input.filter(|_| self.error.is_none()), |flow, (id, module, input)| {
                flow.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .bg(rgb(WARNING_BG))
                        .text_color(rgb(WARNING))
                        .child(Icon::new(IconName::TriangleAlert).xsmall())
                        .child(format!(
                            "{} #{:02} needs a {} input. The viewport still uses the last applied flow.",
                            module.label(),
                            id.index(),
                            input.label(),
                        )),
                )
            })
            .when(self.error.is_none() && missing_input.is_none(), |flow| {
                flow.child(
                    div()
                        .px_3()
                        .pb_1()
                        .text_size(px(11.0))
                        .text_color(rgb(MUTED))
                        .child("Select an output, then an input to connect."),
                )
            })
    }
}

fn module_icon(module: Module) -> IconName {
    match module {
        Module::Rasterization => IconName::Frame,
        Module::PathTracing => IconName::Sun,
        Module::ToneMapping { .. } => IconName::Settings2,
        Module::ViewportOutput => IconName::Eye,
    }
}

fn port_label(direction: &'static str, port: PortType) -> Div {
    let color = match port {
        PortType::LinearSceneColor => LINEAR_PORT,
        PortType::DisplayColor => DISPLAY_PORT,
    };
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1()
        .child(div().size(px(6.0)).rounded_full().bg(rgb(color)))
        .child(
            div()
                .text_color(rgb(color))
                .child(format!("{direction} · {}", port.label())),
        )
}

fn button(
    cx: &mut Context<Bee>,
    id: String,
    label: impl IntoElement,
    action: impl Fn(&mut Bee, &mut Window, &mut Context<Bee>) + Clone + 'static,
) -> Stateful<Div> {
    let selector = id.clone();
    let primary = id == "flow-apply";
    let click = action.clone();
    div()
        .id(SharedString::from(id))
        .debug_selector(move || selector)
        .tab_index(0)
        .cursor_pointer()
        .px_2()
        .py_0p5()
        .rounded_sm()
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(if primary { ACCENT } else { PANEL }))
        .text_color(rgb(if primary { CONTENT } else { TEXT }))
        .hover(|style| style.bg(rgb(if primary { 0xa6c8ff } else { HOVER })))
        .focus(|style| style.border_color(rgb(if primary { TEXT } else { ACCENT })))
        .child(label)
        .on_click(cx.listener(move |view, _, window, cx| click(view, window, cx)))
        .on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                action(view, window, cx);
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size, Modifiers, VisualTestContext};

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    #[test]
    fn gpui_edits_nodes_ports_parameters_and_rejects_invalid_flows() {
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
        });
        let (view, cx) = app.add_window_view(|_, _| Bee::failure("test device".into()));
        cx.simulate_resize(size(px(1100.0), px(1400.0)));
        cx.draw(
            point(px(0.0), px(0.0)),
            size(px(1100.0), px(1400.0)),
            |_, _| view.clone(),
        );
        cx.run_until_parked();

        let original = cx.update(|_, cx| view.read(cx).viewport.flow.active().clone());
        click(cx, "flow-add-node");
        click(cx, "flow-add-raster");
        cx.update(|_, cx| {
            let editor = &view.read(cx).viewport.flow;
            assert_eq!(editor.flow.draft().nodes().count(), 5);
            assert!(!editor.flow.is_applied());
            assert_eq!(editor.active(), &original);
        });
        click(cx, "flow-remove-4");
        cx.update(|_, cx| {
            let editor = &view.read(cx).viewport.flow;
            assert_eq!(editor.flow.draft().nodes().count(), 4);
            assert_eq!(editor.active(), &original);
        });

        // 错误连接和断开的必需输入都不能替换已生效流程。
        click(cx, "flow-output-0");
        click(cx, "flow-input-3");
        click(cx, "flow-apply");
        cx.update(|_, cx| {
            let editor = &view.read(cx).viewport.flow;
            assert!(editor.error.as_deref().unwrap().contains("incompatible"));
            assert_eq!(editor.active(), &original);
        });
        click(cx, "flow-output-2");
        click(cx, "flow-input-3");
        click(cx, "flow-disconnect-2");
        click(cx, "flow-apply");
        cx.update(|_, cx| {
            let editor = &view.read(cx).viewport.flow;
            assert!(editor.error.as_deref().unwrap().contains("required input"));
            assert_eq!(editor.active(), &original);
        });
        click(cx, "flow-output-2");
        click(cx, "flow-input-2");
        click(cx, "flow-apply");
        cx.update(|_, cx| {
            let editor = &view.read(cx).viewport.flow;
            assert!(editor.error.as_deref().unwrap().contains("cycle"));
            assert_eq!(editor.active(), &original);
        });
        click(cx, "flow-output-0");
        click(cx, "flow-input-2");
        click(cx, "flow-exposure-up-2");
        click(cx, "flow-apply");
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert!(view.viewport.flow.flow.is_applied());
            assert_eq!(view.viewport.flow.active().display_source().unwrap().1, 0.5);
            assert_eq!(view.state.snapshot().display.exposure_ev, 0.5);
        });

        // 不支持光追时可编辑连接，但不能把该流程设为生效。
        click(cx, "flow-output-1");
        click(cx, "flow-input-2");
        click(cx, "flow-apply");
        cx.update(|_, cx| {
            let editor = &view.read(cx).viewport.flow;
            assert!(editor
                .error
                .as_deref()
                .unwrap()
                .contains("Path tracing unavailable"));
            let (source, _) = editor.active().display_source().unwrap();
            assert_eq!(editor.active().module(source), Some(Module::Rasterization));
            assert!(!editor.flow.is_applied());
        });
    }
}
