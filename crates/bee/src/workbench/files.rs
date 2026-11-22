use super::theme::{BORDER, CHROME, CONTENT, ERROR, ERROR_BG, MUTED, PANEL};
use super::{prompt_folder, WorkbenchPanel};
use gpui::{div, prelude::*, px, rgb, Context, KeyDownEvent};
use gpui_component::{
    button::{Button, ButtonVariants},
    Disableable, Icon, IconName, Sizable,
};
use std::path::{Path, PathBuf};
use std::{fs, io};

#[derive(Debug)]
struct Entry {
    path: PathBuf,
    directory: bool,
}

#[derive(Default)]
pub(super) struct Files {
    assets: Option<PathBuf>,
    external: bool,
    path: Option<PathBuf>,
    entries: Vec<Entry>,
    loading: bool,
    error: Option<String>,
    generation: u64,
    project_generation: u64,
}

fn read_directory(path: &Path, assets: Option<&Path>) -> Result<Vec<Entry>, String> {
    let read = || -> io::Result<Vec<Entry>> {
        let resolved;
        let directory = if let Some(assets) = assets {
            let outside = || {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "folder is outside project Assets",
                )
            };
            if !path.starts_with(assets) {
                return Err(outside());
            }
            // 使用已解析的目标读取，目录联接不能绕过资源根目录。
            resolved = path.canonicalize()?;
            if !resolved.starts_with(assets) {
                return Err(outside());
            }
            resolved.as_path()
        } else {
            path
        };
        let mut entries = fs::read_dir(directory)?
            .map(|entry| {
                let entry = entry?;
                Ok(Entry {
                    directory: entry.file_type()?.is_dir(),
                    path: path.join(entry.file_name()),
                })
            })
            .collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by(|a, b| {
            b.directory
                .cmp(&a.directory)
                .then_with(|| a.path.file_name().cmp(&b.path.file_name()))
        });
        Ok(entries)
    };
    read().map_err(|error| format!("Could not read {}: {error}", path.display()))
}

impl Files {
    pub(super) fn set_project(
        &mut self,
        assets: Option<PathBuf>,
        cx: &mut Context<WorkbenchPanel>,
    ) {
        self.project_generation = self.project_generation.wrapping_add(1);
        self.assets = assets;
        self.show_assets(cx);
    }

    fn show_assets(&mut self, cx: &mut Context<WorkbenchPanel>) {
        self.external = false;
        self.navigate(self.assets.clone(), cx);
    }

    fn boundary(&self) -> Option<&Path> {
        self.assets.as_deref().filter(|_| !self.external)
    }

    fn parent(&self) -> Option<PathBuf> {
        self.path
            .as_deref()
            .and_then(Path::parent)
            .filter(|parent| {
                self.boundary()
                    .is_none_or(|assets| parent.starts_with(assets))
            })
            .map(Path::to_path_buf)
    }

    fn choose(&self, cx: &mut Context<WorkbenchPanel>) {
        let project_generation = self.project_generation;
        let prompt = prompt_folder(cx, "Choose a folder");
        cx.spawn(async move |panel, cx| {
            let result = prompt.await;
            panel
                .update(cx, |panel, cx| {
                    panel.files.selected(project_generation, result, cx);
                })
                .ok();
        })
        .detach();
    }

    fn selected(
        &mut self,
        project_generation: u64,
        result: Result<Option<PathBuf>, String>,
        cx: &mut Context<WorkbenchPanel>,
    ) {
        if self.project_generation != project_generation {
            return;
        }
        match result {
            Ok(Some(path)) => {
                self.external = true;
                self.navigate(Some(path), cx);
            }
            Ok(None) => {}
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    #[cfg(test)]
    pub(super) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub(super) fn navigate(&mut self, path: Option<PathBuf>, cx: &mut Context<WorkbenchPanel>) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.path = path.clone();
        self.entries.clear();
        self.error = None;
        self.loading = path.is_some();
        cx.notify();

        // 文件系统读取留在后台，旧位置的结果不得覆盖当前目录。
        let Some(path) = path else { return };
        let assets = self.boundary().map(Path::to_path_buf);
        let task = cx.background_spawn(async move { read_directory(&path, assets.as_deref()) });
        cx.spawn(async move |panel, cx| {
            let result = task.await;
            panel
                .update(cx, |panel, cx| {
                    if panel.files.complete(generation, result) {
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
    }

    fn complete(&mut self, generation: u64, result: Result<Vec<Entry>, String>) -> bool {
        if self.generation != generation {
            return false;
        }
        self.loading = false;
        match result {
            Ok(entries) => self.entries = entries,
            Err(error) => self.error = Some(error),
        }
        true
    }

    pub(super) fn render(&self, cx: &mut Context<WorkbenchPanel>) -> impl IntoElement {
        div()
            .tab_group()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .px_3()
                    .py_1()
                    .bg(rgb(CHROME))
                    .child(
                        Button::new("files-choose")
                            .small()
                            .label("Browse Folder…")
                            .debug_selector(|| "files-choose".into())
                            .on_key_down(cx.listener(|panel, event: &KeyDownEvent, _, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                    panel.files.choose(cx);
                                }
                            }))
                            .on_click(cx.listener(|panel, _, _, cx| panel.files.choose(cx))),
                    )
                    .when(self.assets.is_some(), |toolbar| {
                        toolbar.child(
                            Button::new("files-assets")
                                .small()
                                .label("Back to Assets")
                                .debug_selector(|| "files-assets".into())
                                .disabled(!self.external && self.path == self.assets)
                                .on_key_down(cx.listener(|panel, event: &KeyDownEvent, _, cx| {
                                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                        panel.files.show_assets(cx);
                                    }
                                }))
                                .on_click(
                                    cx.listener(|panel, _, _, cx| panel.files.show_assets(cx)),
                                ),
                        )
                    })
                    .child(
                        Button::new("files-up")
                            .small()
                            .label("Up")
                            .debug_selector(|| "files-up".into())
                            .disabled(self.parent().is_none())
                            .on_key_down(cx.listener(|panel, event: &KeyDownEvent, _, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                    if let Some(parent) = panel.files.parent() {
                                        panel.files.navigate(Some(parent), cx);
                                    }
                                }
                            }))
                            .on_click(cx.listener(|panel, _, _, cx| {
                                if let Some(parent) = panel.files.parent() {
                                    panel.files.navigate(Some(parent), cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("files-refresh")
                            .small()
                            .label("Refresh")
                            .debug_selector(|| "files-refresh".into())
                            .disabled(self.path.is_none())
                            .on_key_down(cx.listener(|panel, event: &KeyDownEvent, _, cx| {
                                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                    panel.files.navigate(panel.files.path.clone(), cx);
                                }
                            }))
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel.files.navigate(panel.files.path.clone(), cx);
                            })),
                    ),
            )
            .child(
                div()
                    .id("files-path")
                    .debug_selector(|| "files-path".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(rgb(PANEL))
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .px_3()
                    .py_1p5()
                    .child(
                        Icon::new(IconName::FolderOpen)
                            .xsmall()
                            .text_color(rgb(MUTED)),
                    )
                    .child(div().flex_1().min_w_0().text_ellipsis().child(
                        self.path.as_ref().map_or_else(
                            || "No folder selected".to_string(),
                            |path| path.display().to_string(),
                        ),
                    ))
                    .when(!self.loading && self.error.is_none(), |path| {
                        path.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(rgb(MUTED))
                                .child(format!("{} items", self.entries.len())),
                        )
                    }),
            )
            .when(self.loading, |this| {
                this.child(div().text_color(rgb(MUTED)).child("Loading folder…"))
            })
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .debug_selector(|| "files-error".into())
                        .bg(rgb(ERROR_BG))
                        .rounded_sm()
                        .p_2()
                        .text_color(rgb(ERROR))
                        .child(format!("Error: {error}")),
                )
            })
            .when(
                self.path.is_some()
                    && !self.loading
                    && self.error.is_none()
                    && self.entries.is_empty(),
                |this| {
                    this.child(
                        div()
                            .p_4()
                            .text_center()
                            .text_color(rgb(MUTED))
                            .child("This folder is empty."),
                    )
                },
            )
            .children(self.entries.iter().enumerate().map(|(index, entry)| {
                let name = entry.path.file_name().unwrap_or_default().to_string_lossy();
                let row = div()
                    .flex()
                    .items_center()
                    .w_full()
                    .gap_2()
                    .child(
                        Icon::new(if entry.directory {
                            IconName::Folder
                        } else {
                            IconName::File
                        })
                        .xsmall()
                        .text_color(rgb(MUTED)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_ellipsis()
                            .child(name.into_owned()),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(MUTED))
                            .child(if entry.directory { "Folder" } else { "File" }),
                    );
                if entry.directory {
                    let path = entry.path.clone();
                    let key_path = path.clone();
                    let selector = format!("files-folder-{index}");
                    Button::new(("files-entry", index))
                        .xsmall()
                        .ghost()
                        .w_full()
                        .justify_start()
                        .px_3()
                        .h(px(28.0))
                        .debug_selector(move || selector)
                        .child(row)
                        .on_key_down(cx.listener(move |panel, event: &KeyDownEvent, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                panel.files.navigate(Some(key_path.clone()), cx);
                            }
                        }))
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            panel.files.navigate(Some(path.clone()), cx);
                        }))
                        .into_any_element()
                } else {
                    row.h(px(28.0)).px_3().bg(rgb(CONTENT)).into_any_element()
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::super::scene;
    use super::*;
    use crate::Bee;
    use gpui::{point, px, size, Modifiers};
    use std::time::SystemTime;

    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Self {
            let unique = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("bee-files-{}-{unique}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn file_panel_buttons_enter_and_return_and_keyboard_opens_a_folder() {
        let directory = Directory::new();
        let child = directory.0.join("子目录");
        fs::create_dir(&child).unwrap();
        fs::write(directory.0.join("材质.txt"), "original contents").unwrap();
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            super::super::init_theme(cx);
        });
        let (panel, cx) = app.add_window_view(|_, cx| {
            let bee = cx.new(|_| Bee::failure("test device".into()));
            let selection = cx.new(|_| scene::Selection::default());
            WorkbenchPanel::new(super::super::PanelKind::Files, bee, selection, cx)
        });
        let dimensions = size(px(960.0), px(640.0));
        cx.simulate_resize(dimensions);
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| panel.clone());
        cx.run_until_parked();
        assert!(cx.debug_bounds("files-choose").is_some());
        assert!(cx.debug_bounds("files-path").is_some());
        panel.update(cx, |panel, cx| {
            panel.files.selected(0, Ok(Some(directory.0.clone())), cx)
        });
        cx.run_until_parked();
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| panel.clone());
        let folder = cx.debug_bounds("files-folder-0").unwrap();
        cx.simulate_click(folder.center(), Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(panel.read(cx).files.path.as_ref(), Some(&child)));
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| panel.clone());
        let up = cx.debug_bounds("files-up").unwrap();
        cx.simulate_click(up.center(), Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(panel.read(cx).files.path.as_ref(), Some(&directory.0)));
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| panel.clone());
        cx.update(|window, cx| {
            window.focus(&panel.read(cx).focus);
            for _ in 0..4 {
                window.focus_next();
            }
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(panel.read(cx).files.path.as_ref(), Some(&child));
            assert!(panel.read(cx).files.entries.is_empty());
        });
        assert_eq!(
            fs::read_to_string(directory.0.join("材质.txt")).unwrap(),
            "original contents"
        );
    }

    #[test]
    fn lists_real_entries_without_modifying_them_and_reports_read_errors() {
        let directory = Directory::new();
        let child = directory.0.join("空目录");
        fs::create_dir(&child).unwrap();
        let file = directory.0.join("材质.txt");
        fs::write(&file, "original contents").unwrap();
        let entries = read_directory(&directory.0, None).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries[0].directory);
        assert_eq!(entries[0].path, child);
        assert!(!entries[1].directory);
        assert_eq!(entries[1].path, file);
        assert!(read_directory(&child, None).unwrap().is_empty());
        assert_eq!(fs::read_to_string(&file).unwrap(), "original contents");
        assert!(read_directory(&file, None)
            .unwrap_err()
            .contains("Could not read"));
        fs::remove_dir(&child).unwrap();
        assert!(read_directory(&child, None)
            .unwrap_err()
            .contains("Could not read"));
    }

    #[test]
    fn selection_cancel_navigation_and_out_of_order_reads_preserve_current_location() {
        let directory = Directory::new();
        let child = directory.0.join("子目录");
        fs::create_dir(&child).unwrap();
        let mut app = gpui::TestAppContext::single();
        let panel = app.new(|cx| {
            let bee = cx.new(|_| Bee::failure("test device".into()));
            let selection = cx.new(|_| scene::Selection::default());
            WorkbenchPanel::new(super::super::PanelKind::Files, bee, selection, cx)
        });
        panel.update(&mut app, |panel, cx| {
            assert!(panel.files.path.is_none());
            panel.files.selected(0, Ok(None), cx);
            assert!(panel.files.path.is_none());
            panel.files.selected(0, Ok(Some(directory.0.clone())), cx);
        });
        app.run_until_parked();
        panel.update(&mut app, |panel, cx| {
            assert_eq!(panel.files.entries.len(), 1);
            panel.files.selected(0, Ok(None), cx);
            assert_eq!(panel.files.path.as_ref(), Some(&directory.0));
            assert_eq!(panel.files.entries.len(), 1);
            let stale = panel.files.generation;
            panel.files.navigate(Some(child.clone()), cx);
            assert!(panel.files.entries.is_empty());
            assert!(!panel
                .files
                .complete(stale, read_directory(&directory.0, None)));
            assert!(!panel.files.complete(stale, Err("stale failure".into())));
            assert!(panel.files.loading);
            assert!(panel.files.error.is_none());
        });
        app.run_until_parked();
        panel.update(&mut app, |panel, cx| {
            assert_eq!(panel.files.path.as_ref(), Some(&child));
            assert!(panel.files.entries.is_empty());
            assert!(!panel.files.loading);
            fs::remove_dir(&child).unwrap();
            panel.files.navigate(Some(child.clone()), cx);
        });
        app.run_until_parked();
        panel.update(&mut app, |panel, cx| {
            assert!(panel
                .files
                .error
                .as_ref()
                .unwrap()
                .contains("Could not read"));
            assert!(!panel.files.loading);
            let parent = panel
                .files
                .path
                .as_deref()
                .unwrap()
                .parent()
                .unwrap()
                .to_path_buf();
            panel.files.navigate(Some(parent), cx);
            panel.files.navigate(Some(child.clone()), cx);
            panel.files.navigate(Some(directory.0.clone()), cx);
        });
        app.run_until_parked();
        panel.update(&mut app, |panel, _| {
            assert_eq!(panel.files.path.as_ref(), Some(&directory.0));
            assert!(panel.files.error.is_none());
            assert!(!panel.files.loading);
            assert!(panel.files.entries.is_empty());
        });
    }

    #[test]
    fn project_switch_ignores_stale_reads_and_folder_choices() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let old = root.join("Old").join("Assets");
        let new = root.join("New").join("Assets");
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&new).unwrap();
        fs::write(old.join("old.txt"), "old project").unwrap();
        fs::write(new.join("new.txt"), "new project").unwrap();
        let mut app = gpui::TestAppContext::single();
        let panel = app.new(|cx| {
            let bee = cx.new(|_| Bee::failure("test device".into()));
            let selection = cx.new(|_| scene::Selection::default());
            WorkbenchPanel::new(super::super::PanelKind::Files, bee, selection, cx)
        });
        panel.update(&mut app, |panel, cx| {
            let files = &mut panel.files;
            files.set_project(Some(old.clone()), cx);
            let old_read = files.generation;
            let old_choice = files.project_generation;

            files.set_project(Some(new.clone()), cx);
            assert!(!files.complete(old_read, read_directory(&old, Some(&old))));
            files.selected(old_choice, Ok(Some(old.clone())), cx);
            files.selected(old_choice, Err("late picker failure".into()), cx);
            assert_eq!(files.path(), Some(new.as_path()));
            assert!(files.loading);
            assert!(files.entries.is_empty());
            assert!(files.error.is_none());
        });
        app.run_until_parked();
        panel.update(&mut app, |panel, _| {
            assert!(!panel.files.loading);
            assert_eq!(panel.files.entries.len(), 1);
            assert_eq!(panel.files.entries[0].path, new.join("new.txt"));
        });
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn resource_browsing_rejects_parent_paths_and_links_outside_assets() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let assets = root.join("Assets");
        let outside = directory.path().join("Assets-other");
        fs::create_dir(&assets).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("outside.txt"), "external").unwrap();
        let link = directory.path().join("Assets").join("Linked");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let result = std::process::Command::new("cmd.exe")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&link)
                .arg(&outside)
                .creation_flags(0x0800_0000)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();

        for path in [&root, &assets.join(".."), &assets.join("Linked")] {
            assert!(read_directory(path, Some(&assets))
                .unwrap_err()
                .contains("outside project Assets"));
        }
        assert_eq!(read_directory(&outside, None).unwrap().len(), 1);
        #[cfg(windows)]
        fs::remove_dir(&link).unwrap();
        #[cfg(unix)]
        fs::remove_file(&link).unwrap();
    }
}
