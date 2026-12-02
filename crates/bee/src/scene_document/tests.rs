use super::*;
use crate::project::{Error, Project, ProjectLocation};
use bee_renderer::ModuleParams;
use bee_scene::{Light, Material, TextureAsset, TextureFormat, Transform3};
use serde_json::{json, Value};
use std::{fs, path::Path};

fn project(root: &Path, document: &SceneDocument) -> Project<SceneDocument> {
    Project::create(
        ProjectLocation::ExistingEmptyDirectory(root),
        "Test project",
        "First scene",
        document,
    )
    .unwrap()
}

#[test]
fn version_two_round_trips_pbr_handles_camera_and_invalid_draft() {
    let root = tempfile::tempdir().unwrap();
    let mut doc = SceneDocument::builtin();
    let texture = doc
        .scene
        .add_texture(TextureAsset {
            extent: [1, 1],
            format: TextureFormat::Rgba8Srgb,
            pixels: [20, 30, 40, 255].into(),
        })
        .unwrap();
    let material = doc.scene.materials().next().unwrap().0;
    doc.scene
        .set_material(
            material,
            Material {
                base_color_texture: Some(texture),
                base_color: [0.45, 0.3, 0.2, 0.7],
                metallic: 0.3,
                roughness: 0.7,
                emissive: [0.1, 0.2, 0.3],
                double_sided: true,
            },
        )
        .unwrap();
    doc.scene
        .set_environment(Environment::Equirectangular(texture))
        .unwrap();
    doc.scene
        .add_light(Light::Directional {
            direction: [0.0, -1.0, 0.0],
            radiance: [3.0; 3],
        })
        .unwrap();
    doc.scene
        .add_light(Light::Point {
            position: [0.0, 1.0, 0.0],
            intensity: [2.0; 3],
        })
        .unwrap();
    doc.start_camera.eye.x += 2.0;
    doc.start_camera.near = 0.37;
    doc.render.max_path_bounces = 5;
    let (source, tone, output) = graph_ids(&doc.applied_flow);
    doc.applied_flow
        .set_kind(source, ModuleKind::PathTracing)
        .unwrap();
    doc.applied_flow.node_mut(tone).unwrap().params =
        ModuleParams::ToneMapping { exposure_ev: 1.75 };
    doc.draft_flow.node_mut(tone).unwrap().position = Some([375.0, -25.0]);
    doc.draft_flow
        .connect(Edge::new(tone, "display", source, "color"));
    doc.draft_flow
        .connect(Edge::new(output, "display", tone, "color"));
    let expected = serde_json::to_value(&doc).unwrap();
    let project = project(root.path(), &doc);
    let id = project.manifest().startup_scene;
    let path = project.scene_path(id).unwrap();
    let raw: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(raw["format_version"], 2);

    let mut loaded = project.read_scene(id).unwrap();
    assert_eq!(serde_json::to_value(&loaded.content).unwrap(), expected);
    assert_eq!(
        loaded.content.scene.remove_texture(texture),
        Err(bee_scene::Error::InUse("texture"))
    );
    let mut flow = loaded.content.flow().unwrap();
    assert!(flow.apply_builtin().is_err());
    let (preview, fallback) = flow.execution_graph(&bee_rhi::RayTracingSupport::Unavailable(vec![
        "test device".into(),
    ]));
    assert_eq!(
        preview.node(source).unwrap().kind,
        ModuleKind::Rasterization
    );
    assert_eq!(
        flow.applied().node(source).unwrap().kind,
        ModuleKind::PathTracing
    );
    assert_eq!(fallback[0].node, source);
    assert_eq!(
        loaded.content.world().unwrap().snapshot().camera,
        doc.start_camera
    );
    project.save_scene(&mut loaded).unwrap();
    assert_eq!(
        serde_json::to_value(project.read_scene(id).unwrap().content).unwrap(),
        expected
    );
}

fn graph_ids(
    graph: &ModuleGraph,
) -> (
    bee_renderer::NodeId,
    bee_renderer::NodeId,
    bee_renderer::NodeId,
) {
    let mut ids = graph.nodes().map(|(id, _)| id);
    (
        ids.next().unwrap(),
        ids.next().unwrap(),
        ids.next().unwrap(),
    )
}

#[test]
fn existing_version_one_is_read_only_until_explicit_save_and_original_is_backed_up() {
    let root = tempfile::tempdir().unwrap();
    let transform = Transform3::new(
        0.0, 2.0, 0.0, 0.0, -3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.4, 0.8, -0.9, 1.0,
    );
    let triangle = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let legacy = json!({
        "scene": {
            "geometries": [
                {"vertices": triangle.map(|position| json!({"position": position, "normal": [0, 0, 1]})), "indices": [0, 1, 2]},
                {"vertices": [], "indices": []}
            ],
            "instances": [
                {"geometry": 0, "material": 0, "transform": transform},
                {"geometry": 1, "material": 0, "transform": transform}
            ],
            "materials": [{"albedo": [1.25, 0.2, 0.3]}],
            "lights": [{"position": [1, 2, 3], "intensity": [2, 3, 4]}],
            "environment": [0.05, 0.06, 0.08]
        },
        "start_camera": {"target": [1, 0, 2], "yaw": 0.5, "pitch": -0.2, "distance": 5, "vertical_fov": 0.8, "near": 0.05, "far": 250},
        "render": {"max_path_bounces": 5},
        "applied_flow": {
            "nodes": ["rasterization", null, {"tone_mapping": {"exposure_ev": 140}}, "viewport_output"],
            "connections": [[0, 2], [2, 3]]
        },
        "draft_flow": {
            "nodes": ["path_tracing", null, {"tone_mapping": {"exposure_ev": 1.25}}, "viewport_output"],
            "connections": [[2, 3]]
        }
    });
    let project = project(root.path(), &SceneDocument::blank());
    let id = project.manifest().startup_scene;
    let path = project.scene_path(id).unwrap();
    let original = serde_json::to_vec_pretty(
        &json!({"format_version": 1, "scene_id": id, "content": &legacy}),
    )
    .unwrap();
    fs::write(&path, &original).unwrap();

    let mut loaded = project.read_scene(id).unwrap();
    let doc = &loaded.content;
    assert_eq!(fs::read(&path).unwrap(), original);
    let expected_eye = bee_scene::Point3::new(3.349_344_7, -0.993_346_63, 6.300_447);
    assert!((doc.start_camera.eye - expected_eye).length() < 1.0e-5);
    assert_eq!(doc.start_camera.target.to_array(), [1.0, 0.0, 2.0]);
    assert_eq!(doc.start_camera.fov_y, 0.8);
    assert_eq!(doc.render.max_path_bounces, 5);
    assert_eq!(
        doc.scene.environment(),
        Environment::Constant([0.05, 0.06, 0.08])
    );
    assert_eq!(doc.scene.instances().count(), 2);
    assert_eq!(
        doc.scene.lights().next().unwrap().1,
        &Light::Point {
            position: [1.0, 2.0, 3.0],
            intensity: [2.0, 3.0, 4.0]
        }
    );
    for ((_, instance), count) in doc.scene.instances().zip([3, 0]) {
        assert_eq!(instance.transform, transform);
        let mesh = doc.scene.mesh(instance.mesh).unwrap();
        assert_eq!(mesh.indices.len(), count);
        assert_eq!(mesh.vertices.len(), count);
        for (vertex, position) in mesh.vertices.iter().zip(triangle) {
            assert_eq!(vertex.position, position);
            assert_eq!(vertex.normal, [0.0, 0.0, 1.0]);
            let [x, y, z, w] = vertex.tangent;
            assert_eq!(w, 1.0);
            assert_eq!(z, 0.0);
            assert!((x.hypot(y) - 1.0).abs() < 1.0e-5);
            assert_eq!(vertex.uv, [0.0; 2]);
        }
        let material = doc.scene.material(instance.material).unwrap();
        assert_eq!(material.base_color, [1.25, 0.2, 0.3, 1.0]);
        assert!(material.double_sided);
    }
    assert_eq!(doc.applied_flow.edges()[0].from_port, "color");
    assert_eq!(doc.applied_flow.edges()[1].to_port, "display");
    assert!(doc.applied_flow.nodes().all(|(id, _)| doc
        .applied_flow
        .node(id)
        .unwrap()
        .position
        .is_some()));
    assert!(doc.applied_flow.nodes().any(|(id, _)| matches!(
        doc.applied_flow.node(id).unwrap().params,
        ModuleParams::LegacyToneMapping { exposure_ev: 140.0 }
    )));
    assert!(doc.draft_flow.validate_builtin().is_err());
    assert_eq!(doc.draft_flow.edges().len(), 1);

    let converted = serde_json::to_value(doc).unwrap();
    project.save_scene(&mut loaded).unwrap();
    assert_eq!(
        fs::read(path.with_extension("beescene.bak")).unwrap(),
        original
    );
    let rewritten: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(rewritten["format_version"], 2);
    assert_eq!(
        serde_json::to_value(project.read_scene(id).unwrap().content).unwrap(),
        converted
    );
    fs::write(&path, b"corrupt file").unwrap();
    let backup = project.read_backup(id).unwrap();
    assert_eq!(serde_json::to_value(backup.content()).unwrap(), converted);
    project.restore_backup(backup).unwrap();
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn rejects_corrupt_scenes_and_unknown_versions_before_editing() {
    let root = tempfile::tempdir().unwrap();
    let project = project(root.path(), &SceneDocument::builtin());
    let id = project.manifest().startup_scene;
    let path = project.scene_path(id).unwrap();
    let mut original: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for version in [0, 3] {
        original["format_version"] = json!(version);
        fs::write(&path, original.to_string()).unwrap();
        assert!(
            matches!(project.read_scene(id), Err(Error::UnsupportedVersion { version: v, .. }) if v == version)
        );
    }
    original["format_version"] = json!(2);
    for (pointer, value) in [
        ("/scene_id", json!(uuid::Uuid::nil())),
        ("/content/start_camera/near", json!(0.0)),
        ("/content/render/max_path_bounces", json!(0)),
        ("/content/applied_flow/edges", json!([])),
        (
            "/content/scene/environment",
            json!({"Constant": [-1.0, 0.0, 0.0]}),
        ),
    ] {
        let mut damaged = original.clone();
        *damaged.pointer_mut(pointer).unwrap() = value;
        let bytes = damaged.to_string();
        fs::write(&path, &bytes).unwrap();
        assert!(
            matches!(project.read_scene(id), Err(Error::Invalid { .. })),
            "{pointer}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
    }
}
