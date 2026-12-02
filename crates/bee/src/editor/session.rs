use super::{Editor, Level};
use crate::{
    project::{DeletedScene, Error, LoadedScene, Project, ProjectLocation},
    scene_document::SceneDocument,
};
use bee_renderer::FlowState;
use bee_scene::{Camera, InstanceId, Transform3, WorldState};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs, io, path::PathBuf};
use uuid::Uuid;

pub(super) type SceneProject = Project<SceneDocument>;
type Saved = LoadedScene<SceneDocument>;
type Action = Box<dyn FnOnce(&mut Editor) -> Result<(), String>>;

pub(super) struct Session {
    pub project: SceneProject,
    pub content: Loaded,
}

pub(super) struct Loaded {
    pub saved: Saved,
    pub world: WorldState,
    pub flow: FlowState,
    pub start_camera: Camera,
    changed: HashSet<InstanceId>,
}

impl Loaded {
    fn new(saved: Saved) -> Result<Self, String> {
        let world = saved.content.world().map_err(|error| error.to_string())?;
        let flow = saved.content.flow().map_err(|error| error.to_string())?;
        Ok(Self {
            world,
            flow,
            start_camera: saved.content.start_camera,
            saved,
            changed: HashSet::new(),
        })
    }

    pub fn track_transform(&mut self, id: InstanceId) {
        let matrix = |instance: &bee_scene::Instance| instance.transform;
        if self.saved.content.scene.instance(id).map(matrix)
            == self.world.scene().instance(id).map(matrix)
        {
            self.changed.remove(&id);
        } else {
            self.changed.insert(id);
        }
    }

    fn dirty(&self) -> bool {
        let saved = &self.saved.content;
        !self.changed.is_empty()
            || self.start_camera != saved.start_camera
            || self.world.snapshot().render != saved.render
            || self.flow.applied() != &saved.applied_flow
            || self.flow.draft() != &saved.draft_flow
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Template {
    #[default]
    Blank,
    Example,
}

impl Template {
    fn document(self) -> SceneDocument {
        match self {
            Self::Blank => SceneDocument::blank(),
            Self::Example => SceneDocument::builtin(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum NameAction {
    New,
    Copy,
    Rename,
}

pub(super) enum Dialog {
    NewProject {
        name: String,
        directory: Option<PathBuf>,
        use_empty: bool,
        template: Template,
    },
    Name {
        name: String,
        action: NameAction,
        template: Template,
    },
    Delete {
        replacement: Option<Uuid>,
    },
    Recover {
        project: Option<SceneProject>,
        id: Uuid,
        error: String,
    },
    ConfirmRestore {
        project: Option<SceneProject>,
        id: Uuid,
    },
    Unsaved(Action),
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct RecentProject {
    pub id: Uuid,
    pub name: String,
    pub directory: PathBuf,
}

pub(super) struct Recents {
    path: Option<PathBuf>,
    pub items: Vec<RecentProject>,
}

impl Recents {
    pub fn load(path: Option<PathBuf>) -> (Self, Option<String>) {
        let mut recents = Self {
            path,
            items: Vec::new(),
        };
        let mut error = None;
        if let Some(path) = &recents.path {
            let read = || -> Result<_, Box<dyn std::error::Error>> {
                match fs::read(path) {
                    Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
                    Err(error) => Err(error.into()),
                }
            };
            match read() {
                Ok(items) => recents.items = items,
                Err(cause) => error = Some(format!("Could not read {}: {cause}", path.display())),
            }
        }
        (recents, error)
    }

    fn write(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let write = || -> Result<(), Box<dyn std::error::Error>> {
            let parent = path.parent().ok_or("missing settings directory")?;
            fs::create_dir_all(parent)?;
            let mut file = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer_pretty(file.as_file_mut(), &self.items)?;
            file.as_file().sync_all()?;
            file.persist(path)?;
            Ok(())
        };
        write().map_err(|error| format!("Could not update {}: {error}", path.display()))
    }

    pub fn remove(&mut self, id: Uuid) -> Result<(), String> {
        self.items.retain(|entry| entry.id != id);
        self.write()
    }

    fn remember(&mut self, project: &SceneProject) -> Result<(), String> {
        let id = project.manifest().project_id;
        self.items.retain(|entry| entry.id != id);
        self.items.insert(
            0,
            RecentProject {
                id,
                name: project.manifest().name.clone(),
                directory: project.root().to_owned(),
            },
        );
        self.items.truncate(12);
        self.write()
    }
}

impl Editor {
    pub(super) fn dirty(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.content.dirty())
    }

    pub(super) fn save(&mut self) -> Result<(), String> {
        let preview = self
            .viewport
            .drag
            .as_ref()
            .map(|drag| (drag.id(), drag.initial_matrix()));
        let session = self.session.as_mut().ok_or("No open scene")?;
        let content = &mut session.content;
        let mut scene = content.world.scene().clone();
        if let Some((id, matrix)) = preview {
            scene
                .set_instance_transform(id, matrix)
                .map_err(|error| error.to_string())?;
        }
        let old = std::mem::replace(
            &mut content.saved.content,
            SceneDocument {
                scene,
                start_camera: content.start_camera,
                render: content.world.snapshot().render,
                applied_flow: content.flow.applied().clone(),
                draft_flow: content.flow.draft().clone(),
            },
        );
        if let Err(error) = session.project.save_scene(&mut content.saved) {
            content.saved.content = old;
            return Err(error.to_string());
        }
        content.changed.clear();
        self.notice = Some((Level::Info, "Scene saved".into()));
        Ok(())
    }

    pub(super) fn transform(&mut self, id: InstanceId, matrix: Transform3) -> Result<(), String> {
        let content = &mut self.session.as_mut().ok_or("No open scene")?.content;
        self.viewport.remember_transform(content.world.scene(), id);
        content
            .world
            .scene_mut()
            .set_instance_transform(id, matrix)
            .map_err(|error| error.to_string())?;
        content.track_transform(id);
        Ok(())
    }

    fn leave(
        &mut self,
        action: impl FnOnce(&mut Self) -> Result<(), String> + 'static,
    ) -> Result<(), String> {
        if self.dirty() {
            self.dialog = Some(Dialog::Unsaved(Box::new(action)));
            Ok(())
        } else {
            action(self)
        }
    }

    pub fn request_exit(&mut self) {
        if matches!(self.dialog, Some(Dialog::Unsaved(_))) || self.exit {
            return;
        }
        let result = self.leave(|editor| {
            editor.exit = true;
            Ok(())
        });
        self.report(result);
    }

    pub(super) fn close_project(&mut self) -> Result<(), String> {
        self.leave(|editor| {
            editor.session = None;
            editor.files.set_project(None);
            editor.reset_scene_ui();
            editor.notice = None;
            Ok(())
        })
    }

    pub fn open_project(
        &mut self,
        directory: PathBuf,
        expected: Option<Uuid>,
    ) -> Result<(), String> {
        let project = SceneProject::open(&directory).map_err(|error| match &error {
            Error::Io { path, source }
                if path.ends_with("project.beeproj")
                    && source.kind() == io::ErrorKind::NotFound =>
            {
                format!("No Bee project in {} ({error})", directory.display())
            }
            _ => error.to_string(),
        })?;
        if expected.is_some_and(|id| id != project.manifest().project_id) {
            return Err(format!(
                "{} belongs to a different Bee project",
                directory.display()
            ));
        }
        let startup = project.manifest().startup_scene;
        self.open_scene(Some(project), startup)
    }

    fn project_for<'a>(&'a self, project: &'a Option<SceneProject>) -> &'a SceneProject {
        project
            .as_ref()
            .unwrap_or_else(|| &self.session.as_ref().unwrap().project)
    }

    pub(super) fn open_scene(
        &mut self,
        project: Option<SceneProject>,
        id: Uuid,
    ) -> Result<(), String> {
        let target = self.project_for(&project);
        if self.session.as_ref().is_some_and(|session| {
            session.project.root() == target.root()
                && session.project.manifest().project_id == target.manifest().project_id
                && session.content.saved.id() == id
        }) {
            return project
                .as_ref()
                .map_or(Ok(()), |project| self.recents.remember(project));
        }
        match target
            .read_scene(id)
            .map_err(|error| error.to_string())
            .and_then(Loaded::new)
        {
            Ok(content) => self.leave(move |editor| editor.activate(project, content)),
            Err(error) => {
                self.dialog = Some(Dialog::Recover { project, id, error });
                Ok(())
            }
        }
    }

    pub(super) fn restore_scene(
        &mut self,
        project: Option<SceneProject>,
        id: Uuid,
    ) -> Result<(), String> {
        let backup = self
            .project_for(&project)
            .read_backup(id)
            .map_err(|error| error.to_string())?;
        self.leave(move |editor| {
            let saved = editor
                .project_for(&project)
                .restore_backup(backup)
                .map_err(|error| error.to_string())?;
            editor.activate(project, Loaded::new(saved)?)?;
            editor.notice = Some((Level::Info, "Scene restored from backup".into()));
            Ok(())
        })
    }

    fn activate(&mut self, project: Option<SceneProject>, content: Loaded) -> Result<(), String> {
        let mut recent = Ok(());
        if let Some(project) = project {
            if self.session.as_ref().is_none_or(|session| {
                session.project.root() != project.root()
                    || session.project.manifest().project_id != project.manifest().project_id
            }) {
                self.files.set_project(Some(
                    project
                        .assets_dir()
                        .unwrap_or_else(|_| project.assets_path()),
                ));
            }
            recent = self.recents.remember(&project);
            self.session = Some(Session { project, content });
        } else {
            self.session.as_mut().unwrap().content = content;
        }
        self.reset_scene_ui();
        self.notice = None;
        recent
    }

    pub(super) fn create_project(
        &mut self,
        name: String,
        directory: PathBuf,
        use_empty: bool,
        template: Template,
    ) -> Result<(), String> {
        self.leave(move |editor| {
            let location = if use_empty {
                ProjectLocation::ExistingEmptyDirectory(&directory)
            } else {
                ProjectLocation::NewDirectoryIn(&directory)
            };
            let project = SceneProject::create(location, &name, "Scene", &template.document())
                .map_err(|error| error.to_string())?;
            let saved = project
                .read_scene(project.manifest().startup_scene)
                .map_err(|error| error.to_string())?;
            editor.activate(Some(project), Loaded::new(saved)?)
        })
    }

    pub(super) fn name_scene(
        &mut self,
        action: NameAction,
        name: String,
        template: Template,
    ) -> Result<(), String> {
        let session = self.session.as_mut().unwrap();
        let id = session.content.saved.id();
        match action {
            NameAction::Rename => session
                .project
                .rename_scene(id, &name)
                .map_err(|error| error.to_string()),
            NameAction::Copy => session
                .project
                .copy_scene(id, &name)
                .map(|_| ())
                .map_err(|error| error.to_string()),
            NameAction::New => self.leave(move |editor| {
                let project = &mut editor.session.as_mut().unwrap().project;
                let id = project
                    .new_scene(&name, &template.document())
                    .map_err(|error| error.to_string())?;
                let saved = project.read_scene(id).map_err(|error| error.to_string())?;
                editor.activate(None, Loaded::new(saved)?)
            }),
        }
    }

    pub(super) fn delete_scene(&mut self, replacement: Uuid) -> Result<(), String> {
        let session = self.session.as_ref().unwrap();
        let id = session.content.saved.id();
        if id == replacement {
            return Err("Choose another scene".into());
        }
        let saved = session
            .project
            .read_scene(replacement)
            .map_err(|error| error.to_string())?;
        let prepared = Loaded::new(saved)?;
        self.leave(move |editor| {
            let project = &mut editor.session.as_mut().unwrap().project;
            let startup = (project.manifest().startup_scene == id).then_some(replacement);
            let removed = project
                .delete_scene(id, startup)
                .map_err(|error| error.to_string())?;
            editor.activate(None, prepared)?;
            if let DeletedScene::Retained { path, error } = removed {
                editor.notice = Some((
                    Level::Warning,
                    format!(
                        "Scene file kept at {}. Could not recycle it: {error}",
                        path.display()
                    ),
                ));
            }
            Ok(())
        })
    }
}
