use crate::{Error, GpuSceneFrame, RenderWork, Result};
use bee_rg::{GraphBuilder, RgBuffer, RgTexture};
use bee_rhi::{Device, Format, RayTracingSupport};
use bee_scene::WorldSnapshot;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct NodeId(pub u32);

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum ModuleKind {
    Rasterization,
    PathTracing,
    ToneMapping,
    Output,
    Custom(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum ModuleParams {
    #[default]
    None,
    ToneMapping {
        exposure_ev: f32,
    },
    /// 保留第 1 版文件的曝光值，并沿用旧版的执行范围。
    LegacyToneMapping {
        exposure_ev: f32,
    },
}

impl ModuleParams {
    pub(crate) fn exposure_or(self, default: f32) -> f32 {
        match self {
            Self::ToneMapping { exposure_ev } => exposure_ev,
            Self::LegacyToneMapping { exposure_ev } => exposure_ev.clamp(-126.0, 126.0),
            Self::None => default,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PortType {
    LinearSceneColor,
    DisplayColor,
    Depth,
    Normal,
    Custom(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub struct PortDesc {
    pub name: &'static str,
    pub port_type: PortType,
    pub required: bool,
}

impl PortDesc {
    pub const fn required(name: &'static str, port_type: PortType) -> Self {
        Self {
            name,
            port_type,
            required: true,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub from_node: NodeId,
    pub from_port: String,
    pub to_node: NodeId,
    pub to_port: String,
}

impl ModuleKind {
    pub fn builtin_ports(&self) -> Option<(&'static [PortDesc], &'static [PortDesc])> {
        const COLOR: &[PortDesc] = &[PortDesc::required("color", PortType::LinearSceneColor)];
        const DISPLAY: &[PortDesc] = &[PortDesc::required("display", PortType::DisplayColor)];
        Some(match self {
            Self::Rasterization | Self::PathTracing => (&[], COLOR),
            Self::ToneMapping => (COLOR, DISPLAY),
            Self::Output => (DISPLAY, &[]),
            Self::Custom(_) => return None,
        })
    }
}

impl Edge {
    pub fn new(from_node: NodeId, from_port: &str, to_node: NodeId, to_port: &str) -> Self {
        Self {
            from_node,
            from_port: from_port.into(),
            to_node,
            to_port: to_port.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PortValue {
    Texture(RgTexture),
    Buffer(RgBuffer),
}

pub type PortValues = BTreeMap<String, PortValue>;

#[derive(Clone, Copy)]
pub struct ModuleFrame<'a> {
    pub world: WorldSnapshot<'a>,
    pub frame_slot: u32,
    pub extent: [u32; 2],
    pub gpu_scene: Option<&'a GpuSceneFrame>,
}

#[derive(Clone, Copy)]
pub struct DisplayTarget {
    pub texture: RgTexture,
    pub format: Format,
}

pub struct ModuleBuildContext<'a, 'graph, D> {
    pub node: NodeId,
    pub params: ModuleParams,
    pub graph: &'a mut GraphBuilder<'graph>,
    pub device: &'a mut D,
    pub inputs: &'a PortValues,
    pub frame: ModuleFrame<'a>,
    /// 仅直接连接到输出汇点的模块可写入目标。
    pub display_target: Option<DisplayTarget>,
    pub active: bool,
    pub(crate) display_exposure_ev: f32,
    pub(crate) work: &'a mut RenderWork,
}

pub trait RenderModule<D: Device> {
    fn inputs(&self) -> &[PortDesc];
    fn outputs(&self) -> &[PortDesc];
    fn record_into_graph(&mut self, ctx: &mut ModuleBuildContext<'_, '_, D>) -> Result<PortValues>;
    fn finish_frame(&mut self, _submitted: bool) {}
    fn close(&mut self, _device: &mut D) -> Result<()> {
        Ok(())
    }
}

pub struct ModuleRegistry<D> {
    entries: BTreeMap<ModuleKind, Box<dyn RenderModule<D>>>,
}

impl<D: Device> Default for ModuleRegistry<D> {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }
}

impl<D: Device> ModuleRegistry<D> {
    /// 提交后更新模块历史。丢弃构图结果时传 `false`。
    pub fn finish_frame(&mut self, submitted: bool) {
        for module in self.entries.values_mut() {
            module.finish_frame(submitted);
        }
    }

    pub fn close(&mut self, device: &mut D) -> Result<()> {
        for module in self.entries.values_mut() {
            module.close(device)?;
        }
        Ok(())
    }

    pub fn register(
        &mut self,
        kind: ModuleKind,
        module: impl RenderModule<D> + 'static,
    ) -> Result<()> {
        if kind == ModuleKind::Output || self.entries.contains_key(&kind) {
            return Err(Error::Invalid(format!(
                "module {kind:?} is already registered or reserved"
            )));
        }
        for ports in [module.inputs(), module.outputs()] {
            let mut names = BTreeSet::new();
            for port in ports {
                if port.name.is_empty() || !names.insert(port.name) {
                    return Err(Error::Invalid(format!(
                        "module {kind:?} has invalid/duplicate port {:?}",
                        port.name
                    )));
                }
            }
        }
        self.entries.insert(kind, Box::new(module));
        Ok(())
    }

    fn ports(&self, kind: &ModuleKind) -> Result<(&[PortDesc], &[PortDesc])> {
        if *kind == ModuleKind::Output {
            return Ok(kind.builtin_ports().unwrap());
        }
        let module = self
            .entries
            .get(kind)
            .ok_or_else(|| Error::Invalid(format!("module {kind:?} is not registered")))?;
        Ok((module.inputs(), module.outputs()))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModuleNode {
    pub kind: ModuleKind,
    #[serde(default)]
    pub params: ModuleParams,
    #[serde(default)]
    pub position: Option<[f32; 2]>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModuleGraph {
    next: u32,
    nodes: BTreeMap<NodeId, ModuleNode>,
    edges: Vec<Edge>,
}

impl ModuleGraph {
    /// 布局变化不影响已经生效的渲染流程。
    pub fn same_execution(&self, other: &Self) -> bool {
        self.edges == other.edges
            && self.nodes.len() == other.nodes.len()
            && self
                .nodes
                .iter()
                .zip(&other.nodes)
                .all(|((id, a), (other_id, b))| {
                    id == other_id && a.kind == b.kind && a.params == b.params
                })
    }

    pub fn add_node(&mut self, kind: ModuleKind) -> NodeId {
        // 文件中的计数器可能指向已占用的 ID，不能覆盖现有节点。
        let id = (self.next..=u32::MAX)
            .chain(0..self.next)
            .map(NodeId)
            .find(|id| !self.nodes.contains_key(id))
            .expect("module node ID exhausted");
        self.next = id.0.wrapping_add(1);
        self.nodes.insert(
            id,
            ModuleNode {
                kind,
                params: ModuleParams::None,
                position: None,
            },
        );
        id
    }

    pub fn set_kind(&mut self, id: NodeId, kind: ModuleKind) -> Result<()> {
        let node = self
            .node_mut(id)
            .ok_or_else(|| Error::Invalid(format!("unknown module node {id:?}")))?;
        if node.kind != kind {
            node.kind = kind;
            node.params = ModuleParams::None;
        }
        Ok(())
    }

    pub fn remove_node(&mut self, id: NodeId) -> Option<ModuleKind> {
        self.edges
            .retain(|edge| edge.from_node != id && edge.to_node != id);
        self.nodes.remove(&id).map(|node| node.kind)
    }

    pub fn nodes(&self) -> impl Iterator<Item = (NodeId, &ModuleKind)> {
        self.nodes.iter().map(|(&id, node)| (id, &node.kind))
    }

    pub fn node(&self, id: NodeId) -> Option<&ModuleNode> {
        self.nodes.get(&id)
    }

    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut ModuleNode> {
        self.nodes.get_mut(&id)
    }

    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    /// 保留不完整的草稿连接。提交时统一校验。
    pub fn connect(&mut self, edge: Edge) {
        self.edges.push(edge);
    }

    pub fn disconnect(&mut self, node: NodeId, port: &str) {
        self.edges
            .retain(|edge| edge.to_node != node || edge.to_port != port);
    }

    pub fn disconnect_edge(&mut self, edge: &Edge) {
        self.edges.retain(|existing| existing != edge);
    }

    pub fn validate_structure(&self, registry: &ModuleRegistry<impl Device>) -> Result<()> {
        self.order(|kind| registry.ports(kind), false).map(|_| ())
    }

    pub fn topological_order(&self, registry: &ModuleRegistry<impl Device>) -> Result<Vec<NodeId>> {
        self.order(|kind| registry.ports(kind), true)
    }

    pub fn validate_builtin(&self) -> Result<()> {
        self.order(
            |kind| {
                kind.builtin_ports()
                    .ok_or_else(|| Error::Invalid(format!("unknown built-in module {kind:?}")))
            },
            true,
        )
        .map(|_| ())
    }

    /// 草稿可包含暂时不能执行的连接，保存时只校验数据完整性。
    pub fn validate_draft_data(&self) -> Result<()> {
        for (&id, node) in &self.nodes {
            let finite = match node.params {
                ModuleParams::None => true,
                ModuleParams::ToneMapping { exposure_ev }
                | ModuleParams::LegacyToneMapping { exposure_ev } => exposure_ev.is_finite(),
            };
            if node.kind.builtin_ports().is_none()
                || !finite
                || node
                    .position
                    .is_some_and(|pos| !pos.into_iter().all(f32::is_finite))
            {
                return Err(Error::Invalid(format!(
                    "invalid saved module data at {id:?}"
                )));
            }
        }
        for edge in &self.edges {
            if !self.nodes.contains_key(&edge.from_node) || !self.nodes.contains_key(&edge.to_node)
            {
                return Err(Error::Invalid(format!(
                    "edge {edge:?} refers to a missing module"
                )));
            }
        }
        Ok(())
    }

    fn order<'a>(
        &self,
        ports: impl Fn(&ModuleKind) -> Result<(&'a [PortDesc], &'a [PortDesc])>,
        complete: bool,
    ) -> Result<Vec<NodeId>> {
        let ports = self
            .nodes
            .iter()
            .map(|(&id, node)| {
                if let ModuleParams::ToneMapping { exposure_ev }
                | ModuleParams::LegacyToneMapping { exposure_ev } = node.params
                {
                    if node.kind != ModuleKind::ToneMapping {
                        return Err(Error::Invalid(format!(
                            "exposure requires a tone mapping node, got {id:?}"
                        )));
                    }
                    if !exposure_ev.is_finite()
                        || (matches!(node.params, ModuleParams::ToneMapping { .. })
                            && !exposure_ev.exp2().is_finite())
                    {
                        return Err(Error::Invalid(format!(
                            "tone mapping node {id:?} has an invalid exposure_ev"
                        )));
                    }
                }
                ports(&node.kind).map(|ports| (id, ports))
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        let mut incoming: BTreeMap<_, usize> = self.nodes.keys().map(|&id| (id, 0)).collect();
        let mut occupied = BTreeSet::new();
        let mut outgoing: BTreeMap<NodeId, Vec<&Edge>> = BTreeMap::new();
        for edge in &self.edges {
            let (from, to) = (edge.from_node, edge.to_node);
            let output = ports
                .get(&from)
                .and_then(|(_, outputs)| outputs.iter().find(|port| port.name == edge.from_port))
                .ok_or_else(|| {
                    Error::Invalid(format!("unknown output {from:?}.{}", edge.from_port))
                })?;
            let input = ports
                .get(&to)
                .and_then(|(inputs, _)| inputs.iter().find(|port| port.name == edge.to_port))
                .ok_or_else(|| Error::Invalid(format!("unknown input {to:?}.{}", edge.to_port)))?;
            if output.port_type != input.port_type {
                return Err(Error::Invalid(format!(
                    "port type mismatch {from:?}.{} ({:?}) -> {to:?}.{} ({:?})",
                    output.name, output.port_type, input.name, input.port_type,
                )));
            }
            if !occupied.insert((to, input.name)) {
                return Err(Error::Invalid(format!(
                    "input {to:?}.{} has multiple connections",
                    input.name
                )));
            }
            *incoming.get_mut(&to).unwrap() += 1;
            outgoing.entry(from).or_default().push(edge);
        }
        if complete {
            if self
                .nodes
                .values()
                .filter(|node| node.kind == ModuleKind::Output)
                .count()
                != 1
            {
                return Err(Error::Invalid(
                    "a flow must have exactly one output node".into(),
                ));
            }
            for (&id, (inputs, _)) in &ports {
                for port in *inputs {
                    if port.required && !occupied.contains(&(id, port.name)) {
                        return Err(Error::Invalid(format!(
                            "missing required input {id:?}.{}",
                            port.name
                        )));
                    }
                }
            }
        }

        let mut ready: VecDeque<_> = incoming
            .iter()
            .filter_map(|(&id, &count)| (count == 0).then_some(id))
            .collect();
        let mut order = Vec::with_capacity(self.nodes.len());
        while let Some(id) = ready.pop_front() {
            order.push(id);
            for edge in outgoing.get(&id).into_iter().flatten() {
                let count = incoming.get_mut(&edge.to_node).unwrap();
                *count -= 1;
                if *count == 0 {
                    ready.push_back(edge.to_node);
                }
            }
        }
        if order.len() != self.nodes.len() {
            let edge = self
                .edges
                .iter()
                .find(|edge| incoming[&edge.from_node] != 0 && incoming[&edge.to_node] != 0)
                .unwrap();
            return Err(Error::Invalid(format!(
                "flow contains a cycle involving {:?}.{} -> {:?}.{}",
                edge.from_node, edge.from_port, edge.to_node, edge.to_port,
            )));
        }
        Ok(order)
    }

    pub fn lower<D: Device>(
        &self,
        registry: &mut ModuleRegistry<D>,
        device: &mut D,
        graph: &mut GraphBuilder<'_>,
        frame: ModuleFrame<'_>,
        display_target: Option<DisplayTarget>,
    ) -> Result<RgTexture> {
        self.lower_frame(
            registry,
            device,
            graph,
            frame,
            display_target,
            &mut RenderWork::default(),
        )
    }

    pub(crate) fn active_nodes(&self) -> BTreeSet<NodeId> {
        let mut pending: Vec<_> = self
            .nodes()
            .filter_map(|(id, kind)| (*kind == ModuleKind::Output).then_some(id))
            .collect();
        let mut active = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if active.insert(id) {
                pending.extend(
                    self.edges
                        .iter()
                        .filter(|edge| edge.to_node == id)
                        .map(|edge| edge.from_node),
                );
            }
        }
        active
    }

    pub(crate) fn lower_frame<D: Device>(
        &self,
        registry: &mut ModuleRegistry<D>,
        device: &mut D,
        graph: &mut GraphBuilder<'_>,
        frame: ModuleFrame<'_>,
        display_target: Option<DisplayTarget>,
        work: &mut RenderWork,
    ) -> Result<RgTexture> {
        let order = self.topological_order(registry)?;
        let active = self.active_nodes();
        let output_node = self
            .nodes
            .iter()
            .find(|(_, node)| node.kind == ModuleKind::Output)
            .unwrap()
            .0;
        let output_edge = self
            .edges
            .iter()
            .find(|edge| edge.to_node == *output_node)
            .unwrap();
        let display_exposure_ev = self.nodes[&output_edge.from_node]
            .params
            .exposure_or(frame.world.display.exposure_ev);
        let mut upstream: BTreeMap<NodeId, PortValues> = BTreeMap::new();
        for node in order.into_iter().filter(|node| node != output_node) {
            let mut inputs = PortValues::new();
            for edge in self.edges.iter().filter(|edge| edge.to_node == node) {
                let value = upstream[&edge.from_node]
                    .get(&edge.from_port)
                    .ok_or_else(|| {
                        Error::Invalid(format!(
                            "module {:?} did not produce {}",
                            edge.from_node, edge.from_port
                        ))
                    })?;
                inputs.insert(edge.to_port.clone(), *value);
            }
            let info = &self.nodes[&node];
            let module = registry.entries.get_mut(&info.kind).unwrap();
            let values = module.record_into_graph(&mut ModuleBuildContext {
                node,
                params: info.params,
                graph,
                device,
                inputs: &inputs,
                frame,
                active: active.contains(&node),
                display_exposure_ev,
                work,
                display_target: if output_edge.from_node == node {
                    display_target
                } else {
                    None
                },
            })?;
            for (name, value) in &values {
                let declared = module.outputs().iter().find(|port| port.name == name);
                if !declared.is_some_and(|port| {
                    matches!(value, PortValue::Texture(_))
                        || matches!(port.port_type, PortType::Custom(_))
                }) {
                    return Err(Error::Invalid(format!("invalid output {node:?}.{name}")));
                }
            }
            upstream.insert(node, values);
        }
        match upstream[&output_edge.from_node].get(&output_edge.from_port) {
            Some(&PortValue::Texture(texture)) => Ok(texture),
            _ => Err(Error::Invalid(format!(
                "missing display texture {:?}.{}",
                output_edge.from_node, output_edge.from_port,
            ))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fallback {
    pub node: NodeId,
    pub reasons: Vec<String>,
}

#[derive(Clone)]
pub struct FlowState {
    applied: ModuleGraph,
    draft: ModuleGraph,
}

impl FlowState {
    pub fn from_saved(applied: ModuleGraph, draft: ModuleGraph) -> Result<Self> {
        applied.validate_draft_data()?;
        applied.validate_builtin()?;
        draft.validate_draft_data()?;
        Ok(Self { applied, draft })
    }

    pub fn apply_builtin(&mut self) -> Result<()> {
        self.draft.validate_draft_data()?;
        self.draft.validate_builtin()?;
        self.applied = self.draft.clone();
        Ok(())
    }

    pub fn new(graph: ModuleGraph, registry: &ModuleRegistry<impl Device>) -> Result<Self> {
        graph.topological_order(registry)?;
        Ok(Self {
            draft: graph.clone(),
            applied: graph,
        })
    }

    pub fn applied(&self) -> &ModuleGraph {
        &self.applied
    }

    pub fn draft(&self) -> &ModuleGraph {
        &self.draft
    }

    pub fn draft_mut(&mut self) -> &mut ModuleGraph {
        &mut self.draft
    }

    pub fn apply(&mut self, registry: &ModuleRegistry<impl Device>) -> Result<()> {
        self.draft.topological_order(registry)?;
        self.applied = self.draft.clone();
        Ok(())
    }

    pub fn execution_graph(&self, ray_tracing: &RayTracingSupport) -> (ModuleGraph, Vec<Fallback>) {
        let mut graph = self.applied.clone();
        let mut fallbacks = Vec::new();
        if let RayTracingSupport::Unavailable(reasons) = ray_tracing {
            for (&node, info) in &mut graph.nodes {
                if info.kind == ModuleKind::PathTracing {
                    info.kind = ModuleKind::Rasterization;
                    fallbacks.push(Fallback {
                        node,
                        reasons: reasons.clone(),
                    });
                }
            }
        }
        (graph, fallbacks)
    }
}

#[cfg(test)]
mod tests;
