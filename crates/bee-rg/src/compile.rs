use crate::{
    access::{Scope, Usage},
    graph::{Lifetime, ResourceDesc, Use},
    Error, GraphBuilder, Result,
};
use bee_rhi::{Format, MemoryLocation, QueueType, TextureLayout};
use std::collections::VecDeque;

#[derive(PartialEq)]
struct PassSignature {
    name: String,
    queue: QueueType,
    side_effect: bool,
    dependencies: Vec<usize>,
    accesses: Vec<Use>,
}

#[derive(PartialEq)]
enum ResourceSignature {
    Transient,
    History(bool),
    External(Scope),
}

#[derive(PartialEq)]
struct GraphSignature {
    passes: Vec<PassSignature>,
    resources: Vec<(
        ResourceSignature,
        Option<Format>,
        MemoryLocation,
        Usage,
        Option<Scope>,
    )>,
    present: Option<usize>,
}

impl GraphSignature {
    fn new(graph: &GraphBuilder) -> Self {
        let passes = graph
            .passes
            .iter()
            .map(|pass| PassSignature {
                name: pass.name.clone(),
                queue: pass.queue,
                side_effect: pass.side_effect,
                dependencies: pass.dependencies.clone(),
                accesses: pass.accesses.clone(),
            })
            .collect();
        // 尺寸和外部句柄只影响物化，不影响编译计划。
        let resources = graph
            .slots
            .iter()
            .map(|slot| {
                let lifetime = match slot.lifetime {
                    Lifetime::Transient => ResourceSignature::Transient,
                    Lifetime::History { reset } => ResourceSignature::History(reset),
                    Lifetime::External { initial, .. } => ResourceSignature::External(initial),
                };
                let (format, location, usage) = match slot.desc {
                    ResourceDesc::Texture(desc) => {
                        (Some(desc.format), desc.location, Usage::Texture(desc.usage))
                    }
                    ResourceDesc::Buffer(desc) => (None, desc.location, Usage::Buffer(desc.usage)),
                };
                (lifetime, format, location, usage, slot.export)
            })
            .collect();
        Self {
            passes,
            resources,
            present: graph.present.map(|(slot, _)| slot),
        }
    }
}

pub struct CompiledPlan {
    pub(crate) order: Vec<usize>,
    pub(crate) incoming: Vec<Vec<usize>>,
    pub(crate) outgoing: Vec<Vec<usize>>,
    pub(crate) usage: Vec<Option<Usage>>,
    names: Vec<String>,
}

impl CompiledPlan {
    pub fn pass_names(&self) -> impl ExactSizeIterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }
}

#[derive(Default)]
pub struct GraphCompiler {
    latest: Option<(GraphSignature, CompiledPlan)>,
    compilations: usize,
}

impl GraphCompiler {
    pub fn compilation_count(&self) -> usize {
        self.compilations
    }

    pub fn compile(&mut self, graph: &GraphBuilder) -> Result<&CompiledPlan> {
        let signature = GraphSignature::new(graph);
        if self
            .latest
            .as_ref()
            .is_none_or(|(previous, _)| previous != &signature)
        {
            self.latest = Some((signature, compile(graph)?));
            self.compilations += 1;
        }
        Ok(&self.latest.as_ref().unwrap().1)
    }
}

const QUEUES: [QueueType; 3] = [QueueType::Graphics, QueueType::Compute, QueueType::Transfer];

fn queue_index(queue: QueueType) -> usize {
    match queue {
        QueueType::Graphics => 0,
        QueueType::Compute => 1,
        QueueType::Transfer => 2,
    }
}

fn sort(
    graph: &GraphBuilder,
    incoming: &[Vec<usize>],
    outgoing: &[Vec<usize>],
    alive: &[bool],
) -> Result<Vec<usize>> {
    let mut indegree = vec![0; alive.len()];
    let mut ready: [VecDeque<_>; QUEUES.len()] = Default::default();
    let mut count = 0;
    for (index, &live) in alive.iter().enumerate() {
        if live {
            count += 1;
            indegree[index] = incoming[index].iter().filter(|&&pass| alive[pass]).count();
            if indegree[index] == 0 {
                ready[queue_index(graph.passes[index].queue)].push_back(index);
            }
        }
    }

    let mut order = Vec::with_capacity(count);
    let mut queue = 0;
    while let Some(next_queue) = (!ready[queue].is_empty())
        .then_some(queue)
        .or_else(|| ready.iter().position(|bucket| !bucket.is_empty()))
    {
        queue = next_queue;
        let pass = ready[queue].pop_front().unwrap();
        order.push(pass);
        for &successor in &outgoing[pass] {
            if alive[successor] {
                indegree[successor] -= 1;
                if indegree[successor] == 0 {
                    ready[queue_index(graph.passes[successor].queue)].push_back(successor);
                }
            }
        }
    }
    if order.len() != count {
        let names = indegree
            .iter()
            .enumerate()
            .filter(|&(_, &n)| n != 0)
            .map(|(i, _)| graph.passes[i].name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(Error::Invalid(format!(
            "render graph dependency cycle involving {names}"
        )));
    }
    Ok(order)
}

fn compile(graph: &GraphBuilder) -> Result<CompiledPlan> {
    let count = graph.passes.len();
    let mut incoming = vec![Vec::new(); count];
    let mut outgoing = vec![Vec::new(); count];
    let mut edge = |from: usize, to: usize| {
        incoming[to].push(from);
        outgoing[from].push(to);
    };
    let mut readers = graph
        .slots
        .iter()
        .map(|s| vec![Vec::new(); s.producers.len()])
        .collect::<Vec<_>>();

    for (index, pass) in graph.passes.iter().enumerate() {
        for &predecessor in &pass.dependencies {
            edge(predecessor, index);
        }
        for &Use {
            slot,
            input,
            access,
        } in &pass.accesses
        {
            let resource = &graph.slots[slot];
            let initialized = match resource.lifetime {
                Lifetime::Transient | Lifetime::History { reset: true } => false,
                Lifetime::History { reset: false } => true,
                Lifetime::External { initial, .. } => {
                    initial.layout != Some(TextureLayout::Undefined)
                }
            };
            if input == 0 && access.reads_previous && !initialized {
                return Err(Error::Invalid(format!(
                    "pass {:?} reads uninitialized resource {:?}",
                    pass.name, resource.name
                )));
            }
            if !access.writes {
                readers[slot][input].push(index);
            }
        }
    }

    // 读者先于下一版本写入，非空读者链也包含同一资源的 WAW 约束。
    let mut roots = Vec::new();
    for (slot, resource) in graph.slots.iter().enumerate() {
        for (version, &producer) in resource.producers.iter().enumerate() {
            let reads = &readers[slot][version];
            if let Some(from) = producer {
                for &to in reads {
                    edge(from, to);
                }
            }
            if let Some(&Some(next)) = resource.producers.get(version + 1) {
                if reads.is_empty() {
                    if let Some(from) = producer {
                        edge(from, next);
                    }
                } else {
                    for &from in reads {
                        edge(from, next);
                    }
                }
            }
        }
        if resource.export.is_some()
            || matches!(resource.lifetime, Lifetime::History { .. })
            || graph.present.is_some_and(|(present, _)| present == slot)
        {
            if let Some(last) = resource.producers.last().copied().flatten() {
                roots.push(last);
            }
        }
    }
    roots.extend(
        graph
            .passes
            .iter()
            .enumerate()
            .filter(|(_, pass)| pass.side_effect)
            .map(|(i, _)| i),
    );
    let mut alive = vec![false; count];
    while let Some(index) = roots.pop() {
        if !alive[index] {
            alive[index] = true;
            roots.extend_from_slice(&incoming[index]);
        }
    }
    let mut order = sort(graph, &incoming, &outgoing, &alive)?;
    if order.len() != count {
        // 即使环被裁剪也须拒绝定义有环的图。
        sort(graph, &incoming, &outgoing, &vec![true; count])?;
    }

    let mut usage = vec![None; graph.slots.len()];
    for &pass in &order {
        for &Use { slot, access, .. } in &graph.passes[pass].accesses {
            let resource = &graph.slots[slot];
            let declared = match resource.desc {
                ResourceDesc::Texture(d) => Usage::Texture(d.usage),
                ResourceDesc::Buffer(d) => Usage::Buffer(d.usage),
            };
            let aggregate = usage[slot].get_or_insert(declared);
            match (aggregate, access.usage) {
                (Usage::Texture(have), Usage::Texture(need)) => {
                    check_usage(have, need, resource, &graph.passes[pass].name)?;
                }
                (Usage::Buffer(have), Usage::Buffer(need)) => {
                    check_usage(have, need, resource, &graph.passes[pass].name)?;
                }
                _ => unreachable!("typed resource and access"),
            }
        }
    }
    for (i, slot) in graph.slots.iter().enumerate() {
        if slot.export.is_some() || graph.present.is_some_and(|(present, _)| present == i) {
            usage[i].get_or_insert_with(|| match slot.desc {
                ResourceDesc::Texture(d) => Usage::Texture(d.usage),
                ResourceDesc::Buffer(d) => Usage::Buffer(d.usage),
            });
        }
    }
    for edges in &mut incoming {
        edges.retain(|&predecessor| alive[predecessor]);
    }
    for edges in &mut outgoing {
        edges.retain(|&successor| alive[successor]);
    }
    if let Some((target, _)) = graph.present {
        // 交换链图像及其后继必须在末次图形提交。稳定划分可保持既有拓扑序。
        let mut late = vec![false; count];
        for &index in &order {
            if late[index]
                || graph.passes[index]
                    .accesses
                    .iter()
                    .any(|access| access.slot == target)
            {
                late[index] = true;
                for &successor in &outgoing[index] {
                    late[successor] = true;
                }
            }
        }
        let tail = order
            .iter()
            .copied()
            .filter(|&index| late[index])
            .collect::<Vec<_>>();
        order.retain(|&index| !late[index]);
        order.extend(tail);
    }
    let names = order
        .iter()
        .map(|&i| graph.passes[i].name.clone())
        .collect();
    Ok(CompiledPlan {
        order,
        incoming,
        outgoing,
        usage,
        names,
    })
}

fn check_usage<F: bitflags::Flags>(
    have: &mut F,
    need: F,
    resource: &crate::graph::Slot,
    pass: &str,
) -> Result<()> {
    if matches!(resource.lifetime, Lifetime::Transient) {
        have.insert(need);
    } else if !have.contains(need) {
        return Err(Error::Invalid(format!(
            "pass {pass:?} requires a usage missing from resource {:?}",
            resource.name
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BufferAccess;
    use bee_rhi::{BufferDesc, BufferUsage, PipelineStage};

    fn desc(size: u64) -> BufferDesc {
        BufferDesc {
            size,
            usage: BufferUsage::empty(),
            location: MemoryLocation::GpuOnly,
        }
    }

    fn chain(size: u64) -> GraphBuilder<'static> {
        let mut graph = GraphBuilder::new();
        let first = graph.add_pass("upload", QueueType::Transfer, false);
        let last = graph.add_pass("overwrite", QueueType::Transfer, true);
        let mid = graph.add_pass("modify", QueueType::Compute, false);
        let read = graph.add_pass("sample", QueueType::Compute, false);
        let dead = graph.add_pass("unused", QueueType::Graphics, false);
        let output = graph.buffer("output", desc(size));
        let unused = graph.buffer("unused buffer", desc(size));
        let v1 = graph
            .write_buffer(first, output, BufferAccess::CopyDestination)
            .unwrap();
        let v2 = graph
            .write_buffer(
                mid,
                v1,
                BufferAccess::StorageReadWrite(PipelineStage::COMPUTE_SHADER),
            )
            .unwrap();
        graph
            .write_buffer(last, v2, BufferAccess::CopyDestination)
            .unwrap();
        graph
            .read_buffer(
                read,
                v2,
                BufferAccess::StorageRead(PipelineStage::COMPUTE_SHADER),
            )
            .unwrap();
        graph
            .write_buffer(dead, unused, BufferAccess::CopyDestination)
            .unwrap();
        graph
    }

    #[test]
    fn sorts_version_chains_culls_and_reuses_the_plan_across_sizes() {
        let mut compiler = GraphCompiler::default();
        let graph = chain(16);
        let plan = compiler.compile(&graph).unwrap();
        assert_eq!(
            plan.pass_names().collect::<Vec<_>>(),
            ["upload", "modify", "sample", "overwrite"]
        );
        assert_eq!(plan.incoming[1], [3]);
        assert_eq!(plan.outgoing[3], [1]);
        assert_eq!(
            plan.usage,
            [
                Some(Usage::Buffer(BufferUsage::COPY_DST | BufferUsage::STORAGE)),
                None
            ]
        );
        compiler.compile(&chain(32)).unwrap();
        assert_eq!(compiler.compilation_count(), 1);
        let mut changed = chain(32);
        changed.add_pass("new pass", QueueType::Graphics, true);
        compiler.compile(&changed).unwrap();
        assert_eq!(compiler.compilation_count(), 2);
    }

    #[test]
    fn rejects_undefined_reads_and_cycles_even_on_dead_branches() {
        let mut graph = GraphBuilder::new();
        let pass = graph.add_pass("read", QueueType::Transfer, false);
        let resource = graph.buffer("missing producer", desc(16));
        graph
            .read_buffer(pass, resource, BufferAccess::CopySource)
            .unwrap();
        let error = GraphCompiler::default()
            .compile(&graph)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("read") && error.contains("missing producer"));

        let mut graph = GraphBuilder::new();
        let a = graph.add_pass("a", QueueType::Transfer, false);
        let b = graph.add_pass("b", QueueType::Transfer, false);
        graph.depends_on(a, b).unwrap();
        graph.depends_on(b, a).unwrap();
        let error = GraphCompiler::default()
            .compile(&graph)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("cycle") && error.contains("a, b"));
    }
}
