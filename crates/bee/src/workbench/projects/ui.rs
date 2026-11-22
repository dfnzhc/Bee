use super::super::theme::{
    ACCENT, BORDER, CHROME, CONTENT, ERROR, ERROR_BG, HOVER, MUTED, PANEL, SELECTED, TEXT, WARNING,
    WARNING_BG,
};
use super::{RecentProject, Workbench};
use bee::{project::SceneEntry, scene_document::SceneDocument};
use gpui::{
    div, prelude::*, px, rgb, AnyElement, App, Context, Div, Entity, SharedString, WeakEntity,
    Window,
};
use gpui_component::{
    button::{Button, ButtonVariant, ButtonVariants},
    checkbox::Checkbox,
    dialog::DialogButtonProps,
    input::{Input, InputState},
    menu::{PopupMenu, PopupMenuItem},
    select::{Select, SelectItem, SelectState},
    tooltip::Tooltip,
    Icon, IconName, IndexPath, Selectable, Sizable, StyledExt, WindowExt,
};
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, OnceLock},
};
use uuid::Uuid;

#[derive(Clone)]
enum Form {
    Project,
    Scene,
    Copy,
    Rename,
}

#[derive(Clone, Default)]
struct FormOptions {
    directory: Option<PathBuf>,
    blank: bool,
    in_place: bool,
    error: Option<&'static str>,
}

fn dialog_heading(title: impl Into<SharedString>, detail: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .pb_3()
        .border_b_1()
        .border_color(rgb(BORDER))
        .child(
            div()
                .text_size(px(20.0))
                .font_semibold()
                .child(title.into()),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(MUTED))
                .child(detail),
        )
}

fn builtin_preview() -> Arc<gpui::Image> {
    static PREVIEW: OnceLock<Arc<gpui::Image>> = OnceLock::new();
    PREVIEW
        .get_or_init(|| {
            // 固定预览来自 Bee 的内置场景，项目选择页无需额外启动渲染。
            Arc::new(gpui::Image::from_bytes(
                gpui::ImageFormat::Jpeg,
                include_bytes!("builtin-preview.jpg").to_vec(),
            ))
        })
        .clone()
}

#[derive(Clone)]
struct SceneChoice {
    id: Uuid,
    name: SharedString,
}

impl SelectItem for SceneChoice {
    type Value = Uuid;

    fn title(&self) -> SharedString {
        self.name.clone()
    }

    fn value(&self) -> &Uuid {
        &self.id
    }
}

fn select<T: SelectItem + 'static>(
    options: Vec<T>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<SelectState<Vec<T>>> {
    let initial = (!options.is_empty()).then_some(IndexPath::default());
    cx.new(|cx| SelectState::new(options, initial, window, cx))
}

fn action_button(id: &'static str, label: &'static str) -> Button {
    Button::new(id)
        .debug_selector(move || id.into())
        .label(label)
        .small()
}

fn confirm_button(button: AnyElement) -> AnyElement {
    div()
        .id("confirm-project-form")
        .debug_selector(|| "confirm-project-form".into())
        .child(button)
        .into_any_element()
}

fn field(label: &'static str, content: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(MUTED))
                .child(label),
        )
        .child(content)
}

impl Workbench {
    pub(in super::super) fn project_titles(&self) -> Option<(SharedString, SharedString)> {
        let session = self.active_session()?;
        let manifest = session.project.manifest();
        let current = manifest
            .scenes
            .iter()
            .find(|scene| scene.id == session.saved.id())?;
        Some((manifest.name.clone().into(), current.name.clone().into()))
    }

    pub(in super::super) fn project_status(&self) -> Option<impl IntoElement> {
        let projects = self.projects.as_ref()?;
        let workspace = projects.session.is_some();
        let notice = projects.notice.as_ref();
        if !workspace && notice.is_none() {
            return None;
        }
        let error = notice.is_some_and(|(_, error)| *error);
        Some(
            div()
                .id("project-status")
                .debug_selector(|| "project-status".into())
                .flex_shrink_0()
                // 保存提示不应改变工作台的画布尺寸并中断手柄拖动。
                .when(workspace, |status| status.h(px(28.0)))
                .max_h(px(88.0))
                .overflow_y_scroll()
                .px_3()
                .py_1()
                .border_t_1()
                .border_color(rgb(BORDER))
                .bg(rgb(if error { ERROR_BG } else { PANEL }))
                .text_size(px(12.0))
                .text_color(rgb(if error { ERROR } else { TEXT }))
                .children(notice.map(|(text, _)| {
                    if error {
                        format!("Error: {text}")
                    } else {
                        text.clone()
                    }
                })),
        )
    }

    pub(in super::super) fn project_chooser(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let projects = self.projects.as_ref().unwrap();
        let page_width = (window.viewport_size().width - px(64.0)).min(px(1068.0));
        let stacked = page_width < px(700.0);
        let preview_width = if stacked {
            page_width
        } else {
            page_width * 0.527
        };
        div()
            .id("project-chooser")
            .debug_selector(|| "project-chooser".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .mx_auto()
                    .w(page_width)
                    .py(px(if stacked { 36.0 } else { 84.0 }))
                    .flex()
                    .when(stacked, |page| page.flex_col())
                    .gap(px(32.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(44.0))
                                    .font_semibold()
                                    .child("Bee Projects"),
                            )
                            .child(
                                div()
                                    .mt_2()
                                    .text_size(px(14.0))
                                    .text_color(rgb(MUTED))
                                    .child("Open a project to start rendering."),
                            )
                            .child(
                                div()
                                    .mt(px(32.0))
                                    .flex()
                                    .gap_2()
                                    .child(
                                        action_button("new-project", "New Project")
                                            .primary()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.new_project_dialog(window, cx);
                                            })),
                                    )
                                    .child(
                                        action_button("open-project", "Open Project…").on_click(
                                            cx.listener(|this, _, window, cx| {
                                                this.choose_project(window, cx);
                                            }),
                                        ),
                                    ),
                            )
                            .child(
                                div()
                                    .mt(px(48.0))
                                    .mb_2()
                                    .pb_2()
                                    .border_b_1()
                                    .border_color(rgb(BORDER))
                                    .text_size(px(16.0))
                                    .font_semibold()
                                    .child("Recent Projects"),
                            )
                            .when(projects.recent.is_empty(), |list| {
                                list.child(
                                    div()
                                        .rounded_md()
                                        .border_1()
                                        .border_color(rgb(BORDER))
                                        .bg(rgb(PANEL))
                                        .p_3()
                                        .text_color(rgb(MUTED))
                                        .child("No recent projects"),
                                )
                            })
                            .children(projects.recent.iter().map(|recent| {
                                self.recent_project(
                                    recent,
                                    projects.failed_recent == Some(recent.id),
                                    cx,
                                )
                            })),
                    )
                    .child(
                        div()
                            .w(preview_width)
                            .flex_shrink_0()
                            .child(
                                gpui::img(builtin_preview())
                                    .w_full()
                                    .h(preview_width * 0.75)
                                    .rounded_md()
                                    .bg(rgb(PANEL)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_start()
                                    .gap_2()
                                    .pt_2()
                                    .text_size(px(11.0))
                                    .text_color(rgb(MUTED))
                                    .child(Icon::new(IconName::Info).xsmall())
                                    .child(
                                        div()
                                            .font_semibold()
                                            .text_color(rgb(TEXT))
                                            .child("Built-in Example"),
                                    )
                                    .child("Two cubes, a ground plane and one point light."),
                            ),
                    ),
            )
    }

    pub(in super::super) fn project_chooser_footer(&self) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(36.0))
            .flex_shrink_0()
            .gap_3()
            .px_3()
            .border_t_1()
            .border_color(rgb(BORDER))
            .bg(rgb(CHROME))
            .text_size(px(11.0))
            .text_color(rgb(MUTED))
            .child(
                div()
                    .min_w_0()
                    .text_ellipsis()
                    .child("Choose a folder containing project.beeproj to reopen a project."),
            )
            .child(div().flex_shrink_0().child("Vulkan"))
    }

    fn recent_project(
        &self,
        recent: &RecentProject,
        unavailable: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let id = recent.id;
        let path = recent.directory.clone();
        let path_label = path.display().to_string();
        div()
            .id(SharedString::from(id.to_string()))
            .mb_2()
            .child(
                action_button("open-recent", "")
                    .ghost()
                    .w_full()
                    .h(px(60.0))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(PANEL))
                    .justify_start()
                    .tooltip(path_label.clone())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .w_full()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(32.0))
                                    .flex_shrink_0()
                                    .rounded_sm()
                                    .bg(rgb(HOVER))
                                    .text_color(rgb(MUTED))
                                    .child(Icon::new(IconName::Folder).small()),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        div()
                                            .text_ellipsis()
                                            .font_semibold()
                                            .child(recent.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_ellipsis()
                                            .text_size(px(11.0))
                                            .text_color(rgb(MUTED))
                                            .child(path_label),
                                    ),
                            )
                            .when(unavailable, |row| {
                                row.child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(rgb(WARNING))
                                        .child("Unavailable"),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_project(path.clone(), Some(id), None, window, cx);
                    })),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .pt_1()
                    .child(
                        action_button("locate-recent", "Locate…")
                            .ghost()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose_folder(
                                    "Locate Bee Project",
                                    move |this, path, window, cx| {
                                        this.open_project(path, Some(id), None, window, cx);
                                    },
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        action_button("remove-recent", "Remove").ghost().on_click(
                            cx.listener(move |this, _, _, cx| this.remove_recent(id, cx)),
                        ),
                    ),
            )
    }

    fn project_menu_item(
        label: impl Into<SharedString>,
        selector: impl Into<SharedString>,
        workbench: &WeakEntity<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + Clone + 'static,
    ) -> PopupMenuItem {
        Self::project_menu_action(Self::menu_item(label, selector), workbench, action)
    }

    fn project_menu_action(
        item: PopupMenuItem,
        workbench: &WeakEntity<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + Clone + 'static,
    ) -> PopupMenuItem {
        let workbench = workbench.clone();
        item.on_click(move |_, window, cx| {
            let workbench = workbench.clone();
            let action = action.clone();
            window.defer(cx, move |window, cx| {
                let _ = workbench.update(cx, |this, cx| {
                    if !this.project_busy() && !this.closing {
                        action(this, window, cx);
                    }
                });
            });
        })
    }

    pub(in super::super) fn file_menu_items(
        &self,
        menu: PopupMenu,
        workbench: &WeakEntity<Self>,
    ) -> PopupMenu {
        menu.item(Self::project_menu_item(
            "New Project...",
            "file-new-project",
            workbench,
            |this, window, cx| this.new_project_dialog(window, cx),
        ))
        .item(Self::project_menu_item(
            "Open Project...",
            "file-open-project",
            workbench,
            Self::choose_project,
        ))
        .item(Self::project_menu_item(
            "Close Project",
            "file-close-project",
            workbench,
            Self::close_project,
        ))
        .separator()
        .item(Self::project_menu_item(
            "Save Scene   Ctrl+S",
            "file-save-scene",
            workbench,
            |this, _, cx| this.save_project_scene(cx),
        ))
        .separator()
    }

    pub(in super::super) fn scene_menu_items(
        &self,
        mut menu: PopupMenu,
        workbench: &WeakEntity<Self>,
    ) -> PopupMenu {
        let session = self.active_session().unwrap();
        let manifest = session.project.manifest();
        let current = session.saved.id();
        menu = menu.min_w(px(280.0)).max_w(px(340.0)).scrollable(true);
        for (index, entry) in manifest.scenes.iter().enumerate() {
            let id = entry.id;
            let selected = id == current;
            let startup = id == manifest.startup_scene;
            let name = SharedString::from(entry.name.clone());
            let item = PopupMenuItem::element(move |_, _| {
                let tooltip = name.clone();
                div()
                    .id(SharedString::from(format!("open-scene-{index}")))
                    .debug_selector(move || format!("open-scene-{index}"))
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_1p5()
                    .px_1()
                    .rounded_sm()
                    .when(selected, |row| row.bg(rgb(SELECTED)))
                    .child(
                        Icon::new(if selected {
                            IconName::Check
                        } else {
                            IconName::Frame
                        })
                        .xsmall()
                        .text_color(rgb(if selected {
                            ACCENT
                        } else {
                            MUTED
                        })),
                    )
                    .child(div().flex_1().min_w_0().text_ellipsis().child(name.clone()))
                    .when(selected, |row| {
                        row.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(rgb(ACCENT))
                                .child("Current"),
                        )
                    })
                    .when(startup, |row| {
                        row.child(
                            div()
                                .rounded_sm()
                                .px_1()
                                .bg(rgb(WARNING_BG))
                                .text_color(rgb(WARNING))
                                .text_size(px(11.0))
                                .child("Startup"),
                        )
                    })
                    .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            });
            menu = menu.item(Self::project_menu_action(
                item,
                workbench,
                move |this, window, cx| {
                    this.open_scene(None, id, window, cx);
                },
            ));
        }
        menu.separator()
            .item(Self::project_menu_item(
                "New Scene...",
                "new-scene",
                workbench,
                |this, window, cx| {
                    this.scene_form(Form::Scene, window, cx);
                },
            ))
            .item(Self::project_menu_item(
                "Copy Saved Scene...",
                "copy-scene",
                workbench,
                |this, window, cx| {
                    this.scene_form(Form::Copy, window, cx);
                },
            ))
            .item(Self::project_menu_item(
                "Rename Scene...",
                "rename-scene",
                workbench,
                |this, window, cx| {
                    this.scene_form(Form::Rename, window, cx);
                },
            ))
            .item(
                Self::project_menu_item(
                    "Set as Startup Scene",
                    "set-startup-scene",
                    workbench,
                    move |this, _, cx| {
                        let result = this
                            .edit_session()
                            .project
                            .set_startup_scene(current)
                            .map(|()| None)
                            .map_err(|error| error.to_string());
                        this.project_notice(result, cx);
                    },
                )
                .disabled(current == manifest.startup_scene),
            )
            .item(Self::project_menu_item(
                "Set Current View as Start View",
                "capture-start-camera",
                workbench,
                |this, _, cx| this.capture_start_camera(cx),
            ))
            .item(
                Self::project_menu_item(
                    "Delete Current Scene...",
                    "delete-scene",
                    workbench,
                    |this, window, cx| this.delete_scene_dialog(window, cx),
                )
                .disabled(manifest.scenes.len() == 1),
            )
    }

    fn new_project_dialog(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.project_busy() {
            self.scene_form(Form::Project, window, cx);
        }
    }

    pub(super) fn confirm_project_action(
        &mut self,
        title: impl Into<SharedString>,
        detail: &'static str,
        (primary, alternate): (&'static str, Option<&'static str>),
        chosen: impl FnOnce(&mut Self, usize, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project_busy() {
            return;
        }
        self.projects.as_mut().unwrap().busy = true;
        let (answer, response) = async_channel::bounded(1);
        let title = title.into();
        let width = (window.viewport_size().width - px(24.0)).min(px(460.0));
        let top = ((window.viewport_size().height - px(186.0)) / 2.0).max(px(12.0));
        let choices: Vec<_> = [
            (None, "project-confirm-cancel", Some("Cancel")),
            (Some(1), "project-confirm-discard", alternate),
            (Some(0), "project-confirm-accept", Some(primary)),
        ]
        .into_iter()
        .filter_map(|(choice, id, label)| {
            Some((
                choice,
                id,
                label?,
                cx.focus_handle().tab_index(0).tab_stop(true),
            ))
        })
        .collect();
        let default_focus = choices[0].3.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let close = answer.clone();
            let confirm = answer.clone();
            let answer = answer.clone();
            let focused_choices = choices.clone();
            let choices = choices.clone();
            dialog
                .w(width)
                .margin_top(top)
                .p_5()
                .title(dialog_heading(title.clone(), detail))
                .confirm()
                .when(alternate == Some("Discard"), |dialog| {
                    dialog.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_color(rgb(MUTED))
                            .child(Icon::new(IconName::Info).xsmall())
                            .child("Save keeps the draft and the last applied flow."),
                    )
                })
                .footer(move |_, _, _, _| {
                    choices
                        .iter()
                        .enumerate()
                        .map(|(index, &(choice, id, label, ref focus))| {
                            let answer = answer.clone();
                            let next = choices[(index + 1) % choices.len()].3.clone();
                            let previous = choices[(index + choices.len() - 1) % choices.len()]
                                .3
                                .clone();
                            let (fill, color, border) = match choice {
                                Some(0) => (ACCENT, CONTENT, ACCENT),
                                Some(1) => (ERROR_BG, ERROR, ERROR),
                                _ => (PANEL, TEXT, PANEL),
                            };
                            div()
                                .id(id)
                                .debug_selector(move || id.into())
                                .key_context("ProjectConfirmation")
                                .track_focus(focus)
                                .cursor_pointer()
                                .rounded_sm()
                                .border_1()
                                .border_color(rgb(border))
                                .bg(rgb(fill))
                                .text_color(rgb(color))
                                .px_3()
                                .py_1()
                                .hover(|style| {
                                    style.bg(rgb(if choice.is_none() { HOVER } else { fill }))
                                })
                                .focus(|style| {
                                    style.border_color(rgb(if choice == Some(0) {
                                        TEXT
                                    } else {
                                        ACCENT
                                    }))
                                })
                                .child(label)
                                .on_action(move |_: &crate::FocusNext, window, _| {
                                    window.focus(&next)
                                })
                                .on_action(move |_: &crate::FocusPrevious, window, _| {
                                    window.focus(&previous)
                                })
                                .on_click(move |_, window, cx| {
                                    if let Some(choice) = choice {
                                        let _ = answer.try_send(choice);
                                    }
                                    answer.close();
                                    window.close_dialog(cx);
                                })
                        })
                        .collect()
                })
                // 按 Enter 时只执行当前聚焦的按钮，避免自动保存或恢复。
                .on_ok(move |_, window, _| {
                    let Some((choice, ..)) = focused_choices
                        .iter()
                        .find(|(_, _, _, focus)| focus.is_focused(window))
                    else {
                        return false;
                    };
                    if let Some(choice) = *choice {
                        let _ = confirm.try_send(choice);
                    }
                    true
                })
                .on_close(move |_, _, _| {
                    close.close();
                })
        });
        window.focus(&default_focus);
        cx.spawn_in(window, async move |view, cx| {
            let response = response.recv().await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.projects.as_mut().unwrap().busy = false;
                if let Ok(response) = response {
                    chosen(this, response, window, cx);
                }
            });
        })
        .detach();
    }

    fn scene_form(&self, form: Form, window: &mut Window, cx: &mut Context<Self>) {
        let current = self
            .project_titles()
            .map(|(_, scene)| scene)
            .unwrap_or_default();
        let (title, subtitle, command, suggestion) = match form {
            Form::Project => (
                "New Project",
                "Choose a location and the first scene template.",
                "Create",
                "New Project".into(),
            ),
            Form::Scene => (
                "New Scene",
                "Choose a name and template for the scene.",
                "Create",
                "New Scene".into(),
            ),
            Form::Copy => (
                "Copy Saved Scene",
                "Copy the last saved version of this scene.",
                "Copy",
                format!("{current} Copy").into(),
            ),
            Form::Rename => (
                "Rename Scene",
                "Enter a new name for this scene.",
                "Rename",
                current,
            ),
        };
        let is_project = matches!(form, Form::Project);
        let has_template = matches!(form, Form::Project | Form::Scene);
        let name = cx.new(|cx| InputState::new(window, cx).default_value(suggestion));
        let options = Rc::new(RefCell::new(FormOptions::default()));
        let workbench = cx.weak_entity();
        window.open_dialog(cx, move |dialog, window, _| {
            let width = (window.viewport_size().width - px(24.0)).min(px(464.0));
            let estimated_height = if is_project {
                390.0
            } else if has_template {
                278.0
            } else {
                218.0
            };
            let choices = options.borrow();
            let path_label = choices.directory.as_ref().map_or_else(
                || "Select a folder".to_string(),
                |path| path.display().to_string(),
            );
            let mut body = div().flex().flex_col().gap_3().child(field(
                "Name",
                div()
                    .id("scene-name-input")
                    .debug_selector(|| "scene-name-input".into())
                    .child(Input::new(&name)),
            ));
            if is_project {
                let browse_workbench = workbench.clone();
                let browse_options = options.clone();
                let folder_options = options.clone();
                body = body
                    .child(field(
                        "Location",
                        div()
                            .flex()
                            .items_center()
                            .min_w_0()
                            .rounded_sm()
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(CONTENT))
                            .pl_2()
                            .child(
                                div()
                                    .id("project-location")
                                    .flex_1()
                                    .min_w_0()
                                    .text_ellipsis()
                                    .child(path_label.clone())
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(path_label.clone()).build(window, cx)
                                    }),
                            )
                            .child(
                                action_button("browse-project-location", "Browse…")
                                    .ghost()
                                    .on_click(move |_, window, cx| {
                                        let options = browse_options.clone();
                                        let _ = browse_workbench.update(cx, |this, cx| {
                                            this.choose_folder(
                                                "Choose a location for the Bee project",
                                                move |_, path, window, _| {
                                                    options.borrow_mut().directory = Some(path);
                                                    window.refresh();
                                                },
                                                window,
                                                cx,
                                            );
                                        });
                                    }),
                            ),
                    ))
                    .child(
                        div().debug_selector(|| "project-placement".into()).child(
                            Checkbox::new("use-selected-folder")
                                .label("Use the selected empty folder")
                                .checked(choices.in_place)
                                .small()
                                .on_click(move |checked, window, _| {
                                    folder_options.borrow_mut().in_place = *checked;
                                    window.refresh();
                                }),
                        ),
                    );
            }
            if has_template {
                body = body.child(field(
                    if is_project {
                        "First scene template"
                    } else {
                        "Template"
                    },
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div().flex().gap_1p5().children(
                                [
                                    ("scene-template-example", "Built-in Example", false),
                                    ("scene-template-blank", "Blank", true),
                                ]
                                .into_iter()
                                .map(|(id, label, blank)| {
                                    let options = options.clone();
                                    action_button(id, label)
                                        .selected(choices.blank == blank)
                                        .on_click(move |_, window, _| {
                                            options.borrow_mut().blank = blank;
                                            window.refresh();
                                        })
                                }),
                            ),
                        )
                        .child(div().text_size(px(11.0)).text_color(rgb(MUTED)).child(
                            if choices.blank {
                                "A camera and background. No objects or lights."
                            } else {
                                "Two cubes, a ground plane and one point light."
                            },
                        )),
                ));
            }
            if let Some(error) = choices.error {
                body = body.child(
                    div()
                        .debug_selector(|| "project-form-error".into())
                        .rounded_sm()
                        .bg(rgb(ERROR_BG))
                        .px_2()
                        .py_1()
                        .text_color(rgb(ERROR))
                        .child(error),
                );
            }
            drop(choices);

            dialog
                .w(width)
                .margin_top(
                    ((window.viewport_size().height - px(estimated_height)) / 2.0).max(px(12.0)),
                )
                .p_5()
                .title(dialog_heading(title, subtitle))
                .confirm()
                .footer(|ok, cancel, window, cx| {
                    vec![cancel(window, cx), confirm_button(ok(window, cx))]
                })
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(command)
                        .cancel_variant(ButtonVariant::Ghost),
                )
                .child(body)
                .on_ok({
                    let workbench = workbench.clone();
                    let form = form.clone();
                    let name = name.clone();
                    let options = options.clone();
                    move |_, window, cx| {
                        let name = name.read(cx).value().trim().to_string();
                        let mut choices = options.borrow_mut();
                        let error = if name.is_empty() {
                            Some("Enter a name.")
                        } else if is_project && choices.directory.is_none() {
                            Some("Choose a project location.")
                        } else {
                            None
                        };
                        if let Some(error) = error {
                            choices.error = Some(error);
                            window.refresh();
                            return false;
                        }
                        let choices = choices.clone();
                        let workbench = workbench.clone();
                        let form = form.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = workbench.update(cx, |this, cx| {
                                this.submit_scene_form(form, choices, name, window, cx);
                            });
                        });
                        true
                    }
                })
        });
    }

    fn submit_scene_form(
        &mut self,
        form: Form,
        options: FormOptions,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let document = if options.blank {
            SceneDocument::blank
        } else {
            SceneDocument::builtin
        };
        match form {
            Form::Project => {
                let directory = options.directory.expect("validated project location");
                self.new_project(directory, options.in_place, name, document(), window, cx)
            }
            Form::Scene => self.new_scene(name, document(), window, cx),
            Form::Copy | Form::Rename => {
                let session = self.edit_session();
                let id = session.saved.id();
                let result = if matches!(form, Form::Copy) {
                    session.project.copy_scene(id, &name).map(|_| ())
                } else {
                    session.project.rename_scene(id, &name)
                };
                self.project_notice(result.map(|()| None).map_err(|error| error.to_string()), cx);
            }
        }
    }

    fn delete_scene_dialog(&self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.active_session().unwrap();
        let current = session.saved.id();
        let manifest = session.project.manifest();
        let name = self.project_titles().unwrap().1;
        let alternatives = manifest.scenes.iter().filter(|entry| entry.id != current);
        let choices = alternatives
            .map(|entry| SceneChoice {
                id: entry.id,
                name: entry.name.clone().into(),
            })
            .collect::<Vec<_>>();
        if choices.is_empty() {
            return;
        }
        let select = select(choices, window, cx);
        let label = if current == manifest.startup_scene {
            "Open and set as startup"
        } else {
            "Scene to open"
        };
        let workbench = cx.weak_entity();
        let width = (window.viewport_size().width - px(24.0)).min(px(480.0));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .w(width)
                .p_4()
                .title(div().text_ellipsis().child(format!("Delete {name}?")))
                .confirm()
                .footer(|ok, cancel, window, cx| {
                    vec![cancel(window, cx), confirm_button(ok(window, cx))]
                })
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Delete")
                        .ok_variant(ButtonVariant::Danger),
                )
                .child(field(label, Select::new(&select)))
                .on_ok({
                    let select = select.clone();
                    let workbench = workbench.clone();
                    move |_, window, cx| {
                        let Some(id) = select.read(cx).selected_value().copied() else {
                            return false;
                        };
                        let workbench = workbench.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = workbench.update(cx, |this, cx| {
                                this.delete_current_scene(id, window, cx);
                            });
                        });
                        true
                    }
                })
        });
    }

    pub(super) fn show_recovery(
        &self,
        project: Option<RecentProject>,
        failed: Uuid,
        entries: &[SceneEntry],
        has_backup: bool,
        error: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let choices: Vec<_> = entries
            .iter()
            .filter(|entry| entry.id != failed)
            .map(|entry| SceneChoice {
                id: entry.id,
                name: entry.name.clone().into(),
            })
            .collect();
        let scenes = (!choices.is_empty()).then(|| select(choices, window, cx));
        let workbench = cx.weak_entity();
        let width = (window.viewport_size().width - px(24.0)).min(px(480.0));
        window.open_dialog(cx, move |dialog, _, _| {
            let body = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .id("recovery-error")
                        .debug_selector(|| "recovery-error".into())
                        .bg(rgb(ERROR_BG))
                        .rounded_sm()
                        .p_2()
                        .max_h(px(140.0))
                        .overflow_y_scroll()
                        .text_color(rgb(ERROR))
                        .child(error.clone()),
                )
                .when_some(scenes.as_ref(), |body, scenes| {
                    body.child(field("Choose another scene", Select::new(scenes)))
                });
            dialog
                .w(width)
                .p_4()
                .title("Scene could not be opened")
                .confirm()
                .button_props(DialogButtonProps::default().ok_text("Open Scene"))
                .child(body)
                .footer({
                    let workbench = workbench.clone();
                    let project = project.clone();
                    let can_open = scenes.is_some();
                    move |ok, cancel, window, cx| {
                        let mut buttons = vec![cancel(window, cx)];
                        if has_backup {
                            let workbench = workbench.clone();
                            let project = project.clone();
                            buttons.push(
                                action_button("restore-backup", "Restore Backup")
                                    .on_click(move |_, window, cx| {
                                        window.close_dialog(cx);
                                        let _ = workbench.update(cx, |this, cx| {
                                            this.restore_scene(project.clone(), failed, window, cx);
                                        });
                                    })
                                    .into_any_element(),
                            );
                        }
                        if can_open {
                            buttons.push(confirm_button(ok(window, cx)));
                        }
                        buttons
                    }
                })
                .on_ok({
                    let scenes = scenes.clone();
                    let workbench = workbench.clone();
                    let project = project.clone();
                    move |_, window, cx| {
                        let Some(id) = scenes
                            .as_ref()
                            .and_then(|select| select.read(cx).selected_value().copied())
                        else {
                            return false;
                        };
                        let workbench = workbench.clone();
                        let project = project.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = workbench.update(cx, |this, cx| {
                                if let Some(project) = project {
                                    this.open_project(
                                        project.directory,
                                        Some(project.id),
                                        Some(id),
                                        window,
                                        cx,
                                    );
                                } else {
                                    this.open_scene(None, id, window, cx);
                                }
                            });
                        });
                        true
                    }
                })
        });
    }
}
