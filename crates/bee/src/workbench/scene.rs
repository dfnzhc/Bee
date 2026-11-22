use super::super::transform::{Field, InstanceKey, TransformEdit};
use super::theme::{ACCENT, BORDER, ERROR, HOVER, MUTED, PANEL, SELECTED, TEXT, WARNING};
use super::WorkbenchPanel;
use crate::Bee;
use bee_scene::SceneState;
use gpui::{
    div, prelude::*, px, rgb, App, Context, Div, Entity, KeyDownEvent, SharedString, Subscription,
    Window,
};
use gpui_component::input::{Enter, Input, InputEvent, InputState};
use gpui_component::{ActiveTheme, Icon, IconName, Sizable, StyledExt};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Item {
    Instance(usize),
    Light(usize),
    Camera,
}

impl Item {
    pub(crate) fn exists(self, state: &SceneState) -> bool {
        match self {
            Self::Instance(index) => index < state.scene().instances.len(),
            Self::Light(index) => index < state.scene().lights.len(),
            Self::Camera => true,
        }
    }

    fn label(self) -> String {
        match self {
            Self::Instance(index) => format!("Instance {}", index + 1),
            Self::Light(index) => format!("Point light {}", index + 1),
            Self::Camera => "Camera".into(),
        }
    }

    fn selector(self) -> String {
        match self {
            Self::Instance(index) => format!("scene-instance-{index}"),
            Self::Light(index) => format!("scene-light-{index}"),
            Self::Camera => "scene-camera".into(),
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Instance(_) => IconName::Frame,
            Self::Light(_) => IconName::Sun,
            Self::Camera => IconName::Eye,
        }
    }
}

fn heading(name: &'static str, count: usize) -> Div {
    div()
        .flex()
        .justify_between()
        .items_center()
        .pt_1()
        .pb_0p5()
        .px_2()
        .text_size(px(11.0))
        .font_semibold()
        .text_color(rgb(MUTED))
        .child(name)
        .child(count.to_string())
}

fn item_row(item: Item, selected: bool, bee: Entity<Bee>, generation: u64) -> impl IntoElement {
    let selector = item.selector();
    let key_bee = bee.clone();
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .tab_index(0)
        .tab_stop(true)
        .flex()
        .items_center()
        .gap_1p5()
        .h(px(24.0))
        .px_2()
        .rounded_sm()
        .border_1()
        .border_color(rgb(if selected { SELECTED } else { PANEL }))
        .bg(rgb(if selected { SELECTED } else { PANEL }))
        .text_color(rgb(TEXT))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(if selected { SELECTED } else { HOVER })))
        .focus(|style| style.border_color(rgb(ACCENT)))
        .child(Icon::new(item.icon()).xsmall().text_color(rgb(MUTED)))
        .child(div().flex_1().min_w_0().text_ellipsis().child(item.label()))
        .when(selected, |row| {
            row.child(Icon::new(IconName::Check).xsmall().text_color(rgb(ACCENT)))
        })
        .on_click(move |_, _, cx| bee.update(cx, |bee, cx| bee.select(generation, Some(item), cx)))
        .on_key_down(move |event: &KeyDownEvent, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                key_bee.update(cx, |bee, cx| bee.select(generation, Some(item), cx));
            }
        })
}

pub(super) fn scene_list(bee: Entity<Bee>, cx: &App) -> Div {
    let view = bee.read(cx);
    let current = view.selected();
    let generation = view.viewport.scene_generation;
    let scene = view.state.scene();
    let mut list = div().flex().flex_col().tab_group();
    if current.is_some() {
        let clear_bee = bee.clone();
        let key_bee = bee.clone();
        list = list.child(
            div()
                .id("scene-clear")
                .debug_selector(|| "scene-clear".into())
                .tab_index(0)
                .tab_stop(true)
                .px_2()
                .py_0p5()
                .rounded_sm()
                .border_1()
                .border_color(rgb(PANEL))
                .text_size(px(11.0))
                .text_color(rgb(MUTED))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(HOVER)))
                .focus(|style| style.border_color(rgb(ACCENT)))
                .child("Clear selection")
                .on_click(move |_, _, cx| {
                    clear_bee.update(cx, |bee, cx| bee.select(generation, None, cx))
                })
                .on_key_down(move |event: &KeyDownEvent, _, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        key_bee.update(cx, |bee, cx| bee.select(generation, None, cx));
                    }
                }),
        );
    }
    list = list.child(heading("Instances", scene.instances.len()));
    if scene.instances.is_empty() {
        list = list.child(
            div()
                .debug_selector(|| "scene-instances-empty".into())
                .px_2()
                .py_1()
                .text_size(px(12.0))
                .text_color(rgb(MUTED))
                .child("No instances"),
        );
    }
    for index in 0..scene.instances.len() {
        let item = Item::Instance(index);
        list = list.child(item_row(
            item,
            current == Some(item),
            bee.clone(),
            generation,
        ));
    }
    list = list.child(heading("Lights", scene.lights.len()));
    if scene.lights.is_empty() {
        list = list.child(
            div()
                .debug_selector(|| "scene-lights-empty".into())
                .px_2()
                .py_1()
                .text_size(px(12.0))
                .text_color(rgb(MUTED))
                .child("No lights"),
        );
    }
    for index in 0..scene.lights.len() {
        let item = Item::Light(index);
        list = list.child(item_row(
            item,
            current == Some(item),
            bee.clone(),
            generation,
        ));
    }
    list.child(heading("Camera", 1)).child(item_row(
        Item::Camera,
        current == Some(Item::Camera),
        bee,
        generation,
    ))
}

fn vector(values: [f32; 3]) -> String {
    format!("{}, {}, {}", values[0], values[1], values[2])
}

const TRANSFORM_ROWS: [(&str, &str, Field); 3] = [
    ("position", "Position", Field::Position),
    ("rotation", "Rotation (°)", Field::Rotation),
    ("scale", "Scale (×)", Field::Scale),
];

struct NumericInput {
    state: Entity<InputState>,
    value: Option<f32>,
    error: Option<&'static str>,
    _events: Subscription,
}

impl NumericInput {
    fn reset(&mut self, window: &mut Window, cx: &mut App) {
        self.error = None;
        let text = self.value.map(|v| v.to_string()).unwrap_or_default();
        if self.state.read(cx).value().as_str() != text {
            self.state
                .update(cx, |input, cx| input.set_value(text, window, cx));
        }
    }
}

pub(super) struct TransformFields {
    key: InstanceKey,
    inputs: [NumericInput; 9],
}

impl TransformFields {
    #[cfg(test)]
    pub(super) fn text(&self, index: usize, cx: &App) -> SharedString {
        self.inputs[index].state.read(cx).value()
    }

    fn new(
        key: InstanceKey,
        edit: TransformEdit,
        window: &mut Window,
        cx: &mut Context<WorkbenchPanel>,
    ) -> Self {
        let inputs = std::array::from_fn(|index| {
            let field = TRANSFORM_ROWS[index / 3].2;
            let value = edit.values(field).map(|values| values[index % 3]);
            let state = cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(value.map(|v| v.to_string()).unwrap_or_default())
            });
            let events = cx.subscribe_in(&state, window, move |panel, input, event, window, cx| {
                let Some(fields) = panel
                    .transform_fields
                    .as_mut()
                    .filter(|fields| fields.key == key)
                else {
                    return;
                };
                let cell = &mut fields.inputs[index];
                match event {
                    InputEvent::PressEnter { secondary: false } => {
                        let text = input.read(cx).value();
                        let result = panel.bee.update(cx, |bee, cx| {
                            let (selected, edit) = bee
                                .selected_transform()
                                .ok_or("The selection has changed.")?;
                            if selected != key {
                                return Err("The selection has changed.");
                            }
                            let number =
                                text.trim().parse::<f32>().map_err(|_| "Enter a number.")?;
                            let candidate = edit.with_field(field, index % 3, number)?;
                            bee.commit_transform(key, candidate, cx)?;
                            Ok(candidate)
                        });
                        match result {
                            Ok(edit) => {
                                fields.sync(edit, window, cx);
                                fields.inputs[index].reset(window, cx);
                            }
                            Err(error) => cell.error = Some(error),
                        }
                        cx.notify();
                    }
                    InputEvent::Blur => {
                        cell.reset(window, cx);
                        cx.notify();
                    }
                    InputEvent::Change if cell.error.take().is_some() => cx.notify(),
                    _ => {}
                }
            });
            NumericInput {
                state,
                value,
                error: None,
                _events: events,
            }
        });
        Self { key, inputs }
    }

    fn sync(&mut self, edit: TransformEdit, window: &mut Window, cx: &mut App) {
        for (index, input) in self.inputs.iter_mut().enumerate() {
            let value = edit
                .values(TRANSFORM_ROWS[index / 3].2)
                .map(|values| values[index % 3]);
            if input.value != value {
                input.value = value;
                input.reset(window, cx);
            }
        }
    }

    fn render(&self, cx: &Context<WorkbenchPanel>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .px_1p5()
            .tab_group()
            .children(
                TRANSFORM_ROWS
                    .iter()
                    .enumerate()
                    .map(|(group, &(name, label, _))| {
                        let cells = &self.inputs[group * 3..][..3];
                        div()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(MUTED))
                                    .child(label),
                            )
                            .child(div().flex().gap_1().items_start().children(
                                cells.iter().enumerate().map(|(axis, cell)| {
                                    let axis_label = ["X", "Y", "Z"][axis];
                                    let id = format!("property-{name}-{}", ["x", "y", "z"][axis]);
                                    let index = group * 3 + axis;
                                    let prefix = || {
                                        div()
                                            .text_color(rgb(MUTED))
                                            .text_size(px(10.0))
                                            .child(axis_label)
                                    };
                                    div()
                                        .id(SharedString::from(id.clone()))
                                        .debug_selector(move || id)
                                        .flex_1()
                                        .min_w_0()
                                        .when_some(cell.value, |slot, _| {
                                            slot.child(
                                                Input::new(&cell.state)
                                                    .xsmall()
                                                    .w_full()
                                                    .prefix(prefix()),
                                            )
                                            // Input 已发出提交事件，结束本次按键分发。
                                            .on_action(|_: &Enter, _, cx| cx.stop_propagation())
                                            .on_key_down(cx.listener(
                                                move |panel, event: &KeyDownEvent, window, cx| {
                                                    if event.keystroke.key == "escape" {
                                                        if let Some(fields) =
                                                            &mut panel.transform_fields
                                                        {
                                                            fields.inputs[index].reset(window, cx);
                                                            cx.notify();
                                                            cx.stop_propagation();
                                                        }
                                                    }
                                                },
                                            ))
                                        })
                                        .when(cell.value.is_none(), |slot| {
                                            slot.child(
                                                div()
                                                    .h(px(22.0))
                                                    .flex()
                                                    .gap_2()
                                                    .items_center()
                                                    .px_1p5()
                                                    .text_size(px(11.0))
                                                    .text_color(rgb(MUTED))
                                                    .child(prefix())
                                                    .child("—"),
                                            )
                                        })
                                }),
                            ))
                            .children(cells.iter().enumerate().filter_map(|(axis, cell)| {
                                let error = cell.error?;
                                Some(
                                    div()
                                        .debug_selector(move || {
                                            format!(
                                                "property-error-{name}-{}",
                                                ["x", "y", "z"][axis]
                                            )
                                        })
                                        .text_size(px(11.0))
                                        .text_color(rgb(ERROR))
                                        .child(format!("{} · {error}", ["X", "Y", "Z"][axis])),
                                )
                            }))
                    }),
            )
            .when(self.inputs[3].value.is_none(), |fields| {
                fields.child(
                    div()
                        .debug_selector(|| "property-shear-notice".into())
                        .text_size(px(11.0))
                        .text_color(rgb(WARNING))
                        .child("This matrix has shear. Rotation and scale are read-only."),
                )
            })
    }
}

impl WorkbenchPanel {
    pub(super) fn render_properties(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let bee = self.bee.read(cx);
        let edit = bee
            .selected_transform()
            .map(|(key, edit)| (key, bee.viewport.preview_for(key).unwrap_or(edit)));
        if let Some((key, edit)) = edit {
            if let Some(fields) = self
                .transform_fields
                .as_mut()
                .filter(|fields| fields.key == key)
            {
                fields.sync(edit, window, cx);
            } else {
                self.transform_fields = Some(TransformFields::new(key, edit, window, cx));
            }
        } else {
            self.transform_fields = None;
        }
        properties(
            self.bee.read(cx),
            self.transform_fields
                .as_ref()
                .map(|fields| fields.render(cx)),
            cx,
        )
    }
}

fn details(
    state: &SceneState,
    item: Item,
) -> Option<(String, Vec<(&'static str, &'static str, String)>)> {
    let scene = state.scene();
    let fields = match item {
        Item::Instance(index) => {
            let instance = scene.instances.get(index)?;
            let albedo = scene
                .materials
                .get(instance.material)
                .map(|material| vector(material.albedo))
                .unwrap_or_else(|| "Unavailable".into());
            vec![("albedo", "Linear RGB", albedo)]
        }
        Item::Light(index) => {
            let light = scene.lights.get(index)?;
            vec![
                (
                    "position",
                    "Position (XYZ)",
                    vector([light.position.x, light.position.y, light.position.z]),
                ),
                ("intensity", "Intensity (RGB)", vector(light.intensity)),
            ]
        }
        Item::Camera => {
            let camera = state.camera();
            let position = camera.position();
            vec![
                (
                    "position",
                    "Position (XYZ)",
                    vector([position.x, position.y, position.z]),
                ),
                (
                    "target",
                    "Target (XYZ)",
                    vector([camera.target.x, camera.target.y, camera.target.z]),
                ),
                ("yaw", "Yaw (degrees)", camera.yaw.to_degrees().to_string()),
                (
                    "pitch",
                    "Pitch (degrees)",
                    camera.pitch.to_degrees().to_string(),
                ),
                ("distance", "Distance", camera.distance.to_string()),
                (
                    "fov",
                    "Vertical FOV (degrees)",
                    camera.vertical_fov.to_degrees().to_string(),
                ),
                ("near", "Near", camera.near.to_string()),
                ("far", "Far", camera.far.to_string()),
            ]
        }
    };
    Some((item.label(), fields))
}

fn properties(bee: &Bee, transform: Option<Div>, cx: &App) -> Div {
    let state = &bee.state;
    let Some((item, (title, fields))) = bee
        .selected()
        .and_then(|item| details(state, item).map(|details| (item, details)))
    else {
        let generation = bee.viewport.scene_generation;
        return div()
            .debug_selector(move || format!("properties-empty-{generation}"))
            .p_3()
            .text_color(rgb(MUTED))
            .child(
                div()
                    .font_semibold()
                    .text_color(rgb(TEXT))
                    .child("No selection"),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .child("Select an object in the scene tree or viewport."),
            );
    };
    let mono = cx.theme().mono_font_family.clone();
    let row = |key: &'static str, label, value| {
        div()
            .debug_selector(move || format!("property-{key}"))
            .flex()
            .flex_wrap()
            .items_start()
            .justify_between()
            .gap_x_2()
            .px_1p5()
            .py_1()
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(MUTED))
                    .child(label),
            )
            .child(
                div()
                    .font_family(mono.clone())
                    .text_size(px(11.0))
                    .text_color(rgb(TEXT))
                    .child(value),
            )
    };
    let mut content = div().flex().flex_col().child(
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .p_1p5()
            .text_size(px(15.0))
            .font_semibold()
            .child(Icon::new(item.icon()).xsmall().text_color(rgb(MUTED)))
            .child(title),
    );
    if let Item::Instance(index) = item {
        let instance = &state.scene().instances[index];
        content = content
            .child(
                div()
                    .px_1p5()
                    .pb_2()
                    .text_size(px(11.0))
                    .text_color(rgb(MUTED))
                    .child(format!(
                        "Mesh {} · Material {}",
                        instance.geometry, instance.material
                    )),
            )
            .child(property_section("Transform"))
            .children(transform);
        content
            .child(property_section("Material"))
            .when(
                state.scene().materials.get(instance.material).is_some(),
                |material| material.child(row("material-type", "Type", "Diffuse".to_string())),
            )
            .children(
                fields
                    .into_iter()
                    .map(|(key, label, value)| row(key, label, value)),
            )
    } else {
        content.child(property_section("Details")).children(
            fields
                .into_iter()
                .map(|(key, label, value)| row(key, label, value)),
        )
    }
}

fn property_section(label: &'static str) -> Div {
    div()
        .mt_2()
        .px_1p5()
        .py_1()
        .border_b_1()
        .border_color(rgb(BORDER))
        .text_size(px(11.0))
        .text_color(rgb(MUTED))
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field<'a>(fields: &'a [(&'static str, &'static str, String)], key: &str) -> &'a str {
        &fields.iter().find(|field| field.0 == key).unwrap().2
    }

    #[test]
    fn details_use_the_selected_scene_data() {
        let mut state = SceneState::default();
        let mut scene = state.scene().clone();
        let material_index = scene.instances[1].material;
        scene.materials[material_index].albedo = [0.12, 0.34, 0.56];
        scene.lights[0].position = bee_scene::Point3::new(7.0, 8.0, 9.0);
        scene.lights[0].intensity = [10.0, 11.0, 12.0];
        assert!(state.set_scene(scene));

        let (title, fields) = details(&state, Item::Instance(1)).unwrap();
        assert_eq!(title, "Instance 2");
        assert_eq!(field(&fields, "albedo"), "0.12, 0.34, 0.56");

        let (_, fields) = details(&state, Item::Light(0)).unwrap();
        assert_eq!(field(&fields, "position"), "7, 8, 9");
        assert_eq!(field(&fields, "intensity"), "10, 11, 12");

        let mut camera = state.camera();
        camera.target = bee_scene::Point3::new(1.0, 2.0, 3.0);
        camera.distance = 8.0;
        assert!(state.set_camera(camera));
        let (_, fields) = details(&state, Item::Camera).unwrap();
        assert_eq!(field(&fields, "target"), "1, 2, 3");
        assert_eq!(field(&fields, "distance"), "8");
        assert_eq!(field(&fields, "near"), camera.near.to_string());
        assert_eq!(field(&fields, "far"), camera.far.to_string());
        assert!(details(&state, Item::Instance(usize::MAX)).is_none());
        assert!(details(&state, Item::Light(usize::MAX)).is_none());

        let mut scene = state.scene().clone();
        scene.instances[1].geometry = usize::MAX;
        scene.instances[1].material = usize::MAX;
        assert!(state.set_scene(scene));
        let (_, fields) = details(&state, Item::Instance(1)).unwrap();
        assert_eq!(field(&fields, "albedo"), "Unavailable");
    }
}
