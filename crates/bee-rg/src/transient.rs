use crate::{
    graph::{Lifetime, Physical, ResourceDesc},
    CompiledPlan, Error, GraphBuilder, Result,
};
use bee_rhi::{Device, HeapDesc, HeapId, MemoryRequirements, QueueTopology};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Recipe {
    desc: ResourceDesc,
    first: usize,
    last: usize,
    group: Option<u32>,
}

fn recipes(
    graph: &GraphBuilder,
    plan: &CompiledPlan,
    queues: QueueTopology,
) -> Vec<Option<Recipe>> {
    let mut recipes: Vec<Option<Recipe>> = (0..graph.slots.len()).map(|_| None).collect();
    for (step, &pass) in plan.order.iter().enumerate() {
        let pass = &graph.passes[pass];
        let group = queues.get(pass.queue).group;
        for access in &pass.accesses {
            let slot = access.slot;
            let resource = &graph.slots[slot];
            if !matches!(resource.lifetime, Lifetime::Transient) {
                continue;
            }
            if let Some(recipe) = &mut recipes[slot] {
                recipe.last = step;
                if recipe.group != Some(group) {
                    recipe.group = None;
                }
            } else {
                recipes[slot] = Some(Recipe {
                    desc: resource.desc.with_usage(plan.usage[slot].unwrap()),
                    first: step,
                    last: step,
                    group: Some(group),
                });
            }
        }
    }
    recipes
}

#[derive(Clone)]
struct Placement {
    slot: usize,
    bytes: Range<u64>,
    use_range: Recipe,
}

struct Bucket {
    desc: HeapDesc,
    placed: Vec<Placement>,
}

fn align_up(value: u64, alignment: u64) -> Option<u64> {
    let extra = (alignment - value % alignment) % alignment;
    value.checked_add(extra)
}

fn offset(bucket: &Bucket, recipe: Recipe, req: MemoryRequirements) -> Option<(u64, u64)> {
    // 跨队列资源不参与别名；拓扑序本身不能保证不同物理队列执行先后。
    let mut occupied = bucket
        .placed
        .iter()
        .filter(|past| {
            recipe.group.is_none()
                || past.use_range.group != recipe.group
                || past.use_range.last >= recipe.first
        })
        .map(|placed| placed.bytes.clone())
        .collect::<Vec<_>>();
    occupied.sort_unstable_by_key(|range| range.start);
    let mut cursor = 0;
    let mut best = None;
    for range in occupied
        .into_iter()
        .chain(std::iter::once(bucket.desc.size..bucket.desc.size))
    {
        let start = align_up(cursor, req.alignment)?;
        if start
            .checked_add(req.size)
            .is_some_and(|end| end <= range.start)
        {
            let candidate = (range.start - start - req.size, start);
            best = Some(best.map_or(candidate, |previous: (u64, u64)| previous.min(candidate)));
        }
        cursor = cursor.max(range.end);
    }
    // 同样考虑可与堆尾旧资源重叠的增长位置。
    let tail = bucket
        .placed
        .iter()
        .filter(|past| {
            recipe.group.is_none()
                || past.use_range.group != recipe.group
                || past.use_range.last >= recipe.first
        })
        .map(|placed| placed.bytes.end)
        .max()
        .unwrap_or(0);
    let start = align_up(tail, req.alignment)?;
    best.or_else(|| {
        start
            .checked_add(req.size)
            .map(|end| (end - bucket.desc.size.min(end), start))
    })
}

fn overlap(a: &Range<u64>, b: &Range<u64>) -> bool {
    a.start < b.end && b.start < a.end
}

fn predecessors(bytes: Range<u64>, older: &[Placement]) -> Vec<usize> {
    let mut open = vec![bytes];
    let mut result = Vec::new();
    for previous in older.iter().rev() {
        let mut touches = false;
        open = open
            .into_iter()
            .flat_map(|part| {
                if !overlap(&part, &previous.bytes) {
                    return [Some(part), None];
                }
                touches = true;
                [
                    (part.start < previous.bytes.start).then(|| part.start..previous.bytes.start),
                    (previous.bytes.end < part.end).then(|| previous.bytes.end..part.end),
                ]
            })
            .flatten()
            .collect();
        if touches {
            result.push(previous.slot);
        }
        if open.is_empty() {
            break;
        }
    }
    result
}

#[derive(Clone, Copy)]
enum Location {
    Dedicated,
    Placed(usize, u64),
}

struct Packing {
    buckets: Vec<Bucket>,
    locations: Vec<Option<Location>>,
    aliases: Vec<Vec<usize>>,
    frame_aliases: Vec<Vec<usize>>,
}

fn pack(device: &impl Device, recipes: &[Option<Recipe>]) -> Result<Packing> {
    let mut packing = Packing {
        buckets: Vec::new(),
        locations: vec![None; recipes.len()],
        aliases: vec![Vec::new(); recipes.len()],
        frame_aliases: vec![Vec::new(); recipes.len()],
    };
    let mut sorted = recipes
        .iter()
        .enumerate()
        .filter_map(|(i, &recipe)| Some((i, recipe?)))
        .collect::<Vec<_>>();
    sorted.sort_unstable_by_key(|&(i, recipe)| (recipe.first, i));
    for (slot, recipe) in sorted {
        let req = match recipe.desc {
            ResourceDesc::Buffer(desc) => device.buffer_memory_requirements(&desc)?,
            ResourceDesc::Texture(desc) => device.texture_memory_requirements(&desc)?,
        };
        if req.size == 0 || req.alignment == 0 {
            return Err(Error::Invalid(
                "backend returned invalid transient memory requirements".into(),
            ));
        }
        if req.requires_dedicated || req.memory_types == 0 {
            packing.locations[slot] = Some(Location::Dedicated);
            continue;
        }
        let location = recipe.desc.location();
        let best = packing
            .buckets
            .iter()
            .enumerate()
            .filter_map(|(index, bucket)| {
                if bucket.desc.location != location
                    || bucket.desc.memory_types & req.memory_types == 0
                {
                    return None;
                }
                let (waste, start) = offset(bucket, recipe, req)?;
                let end = start.checked_add(req.size)?;
                let growth = end.saturating_sub(bucket.desc.size);
                Some((growth, waste, index, start))
            })
            .min();
        let (index, start) = if let Some((_, _, index, start)) = best {
            (index, start)
        } else {
            let index = packing.buckets.len();
            packing.buckets.push(Bucket {
                desc: HeapDesc {
                    size: 0,
                    memory_types: req.memory_types,
                    location,
                },
                placed: Vec::new(),
            });
            (index, 0)
        };
        let bytes = start..start + req.size;
        let bucket = &mut packing.buckets[index];
        bucket.desc.size = bucket.desc.size.max(bytes.end);
        bucket.desc.memory_types &= req.memory_types;
        packing.aliases[slot] = predecessors(bytes.clone(), &bucket.placed);
        bucket.placed.push(Placement {
            slot,
            bytes,
            use_range: recipe,
        });
        packing.locations[slot] = Some(Location::Placed(index, start));
    }
    // 首次使用可能覆盖上一帧末尾仍占用的别名区间。
    for bucket in &packing.buckets {
        for placed in &bucket.placed {
            packing.frame_aliases[placed.slot] = predecessors(placed.bytes.clone(), &bucket.placed);
        }
    }
    Ok(packing)
}

pub(crate) fn allocate(
    device: &mut impl Device,
    desc: ResourceDesc,
    placed: Option<(HeapId, u64)>,
) -> Result<Physical> {
    Ok(match (desc, placed) {
        (ResourceDesc::Buffer(desc), Some((heap, offset))) => {
            Physical::Buffer(device.create_placed_buffer(heap, offset, &desc)?)
        }
        (ResourceDesc::Texture(desc), Some((heap, offset))) => {
            Physical::Texture(device.create_placed_texture(heap, offset, &desc)?)
        }
        (ResourceDesc::Buffer(desc), None) => Physical::Buffer(device.create_buffer(&desc)?),
        (ResourceDesc::Texture(desc), None) => Physical::Texture(device.create_texture(&desc)?),
    })
}

pub(crate) fn destroy(device: &mut impl Device, resource: Physical) -> Result<()> {
    Ok(match resource {
        Physical::Buffer(buffer) => device.destroy_buffer(buffer)?,
        Physical::Texture(texture) => device.destroy_texture(texture)?,
    })
}

fn dispose(
    device: &mut impl Device,
    resources: impl Iterator<Item = Physical>,
    heaps: impl Iterator<Item = HeapId>,
) -> Result<()> {
    let mut status = Ok(());
    for resource in resources {
        status = status.and(destroy(device, resource));
    }
    for heap in heaps {
        status = status.and(device.destroy_heap(heap).map_err(Error::from));
    }
    status
}

#[derive(Default)]
pub(crate) struct SlotTransientPool {
    recipes: Vec<Option<Recipe>>,
    heaps: Vec<(HeapId, HeapDesc)>,
    pub resources: Vec<Option<Physical>>,
    pub aliases: Vec<Vec<usize>>,
    pub frame_aliases: Vec<Vec<usize>>,
}

impl SlotTransientPool {
    /// 调用方先等待或初始化当前帧槽，避免重用在途放置资源。
    pub fn prepare(
        &mut self,
        device: &mut impl Device,
        graph: &GraphBuilder,
        plan: &CompiledPlan,
    ) -> Result<bool> {
        let recipes = recipes(graph, plan, device.capabilities().queues);
        if self.recipes == recipes {
            return Ok(false);
        }
        let packing = pack(device, &recipes)?;
        let mut heaps = Vec::with_capacity(packing.buckets.len());
        let mut fresh_heaps = Vec::new();
        let mut reused = vec![false; self.heaps.len()];
        let mut resources = vec![None; recipes.len()];
        let prepare = (|| {
            for (i, bucket) in packing.buckets.iter().enumerate() {
                let mut desc = bucket.desc;
                if let Some(&(id, old)) = self.heaps.get(i).filter(|(_, old)| {
                    old.location == desc.location
                        && old.size >= desc.size
                        && old.memory_types & desc.memory_types == old.memory_types
                }) {
                    reused[i] = true;
                    heaps.push((id, old));
                } else {
                    desc.size = desc
                        .size
                        .checked_add(desc.size / 4)
                        .and_then(|size| align_up(size, 4096))
                        .unwrap_or(desc.size);
                    let id = device.create_heap(&desc)?;
                    fresh_heaps.push(id);
                    heaps.push((id, desc));
                }
            }
            for (slot, loc) in packing.locations.into_iter().enumerate() {
                if let Some(loc) = loc {
                    let placement = match loc {
                        Location::Dedicated => None,
                        Location::Placed(i, offset) => Some((heaps[i].0, offset)),
                    };
                    resources[slot] =
                        Some(allocate(device, recipes[slot].unwrap().desc, placement)?);
                }
            }
            Result::Ok(())
        })();
        if let Err(error) = prepare {
            let _ = dispose(
                device,
                resources.into_iter().flatten(),
                fresh_heaps.into_iter(),
            );
            return Err(error);
        }
        let old_resources = std::mem::replace(&mut self.resources, resources);
        let old_heaps = std::mem::replace(&mut self.heaps, heaps);
        self.recipes = recipes;
        self.aliases = packing.aliases;
        self.frame_aliases = packing.frame_aliases;
        dispose(
            device,
            old_resources.into_iter().flatten(),
            old_heaps
                .into_iter()
                .zip(reused)
                .filter(|(_, reused)| !reused)
                .map(|((id, _), _)| id),
        )?;
        Ok(true)
    }

    pub fn clear(&mut self, device: &mut impl Device) -> Result<()> {
        let old = std::mem::take(self);
        dispose(
            device,
            old.resources.into_iter().flatten(),
            old.heaps.into_iter().map(|(id, _)| id),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        mock::{Event, MockDevice},
        BufferAccess, GraphCompiler, TextureAccess,
    };
    use bee_rhi::*;

    fn graph(size: u64) -> GraphBuilder<'static> {
        let mut graph = GraphBuilder::new();
        let buffer = BufferDesc {
            size,
            usage: BufferUsage::empty(),
            location: MemoryLocation::GpuOnly,
        };
        let a = graph.buffer("A", buffer);
        let b = graph.texture(
            "B",
            TextureDesc {
                extent: [4; 2],
                mips: 1,
                layers: 1,
                format: Format::Rgba8Unorm,
                usage: TextureUsage::empty(),
                location: MemoryLocation::GpuOnly,
            },
        );
        let c = graph.buffer("C", BufferDesc { size: 64, ..buffer });
        let first = graph.add_pass("A", QueueType::Transfer, true);
        graph
            .write_buffer(first, a, BufferAccess::CopyDestination)
            .unwrap();
        let next = graph.add_pass("B and C", QueueType::Transfer, true);
        graph.depends_on(next, first).unwrap();
        graph
            .write_texture(next, b, TextureAccess::CopyDestination)
            .unwrap();
        graph
            .write_buffer(next, c, BufferAccess::CopyDestination)
            .unwrap();
        graph
    }

    #[test]
    fn places_nonoverlapping_resources_together_and_keeps_slots_isolated() {
        let mut device = MockDevice::new(true);
        let mut slot0 = SlotTransientPool::default();
        let mut slot1 = SlotTransientPool::default();
        let mut compiler = GraphCompiler::default();
        let graph_small = graph(64);
        let plan = compiler.compile(&graph_small).unwrap();
        slot0.prepare(&mut device, &graph_small, plan).unwrap();
        slot1.prepare(&mut device, &graph_small, plan).unwrap();
        let placements = device
            .events
            .iter()
            .filter_map(|event| match event {
                Event::Place(resource, heap, offset) => Some((*resource, *heap, *offset)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(placements[0].2, placements[1].2);
        assert_ne!(placements[1].2, placements[2].2);
        assert_eq!(placements[0].1, placements[2].1);
        assert_ne!(placements[0].1, placements[3].1);
        assert_ne!(placements[0].0, placements[3].0);
        assert_eq!(slot0.aliases[1], [0]);
        device.events.clear();
        assert!(!slot0.prepare(&mut device, &graph_small, plan).unwrap());
        assert!(device.events.is_empty());

        let grow = graph(65_536);
        slot0
            .prepare(&mut device, &grow, compiler.compile(&grow).unwrap())
            .unwrap();
        assert!(device
            .events
            .iter()
            .any(|e| matches!(e, Event::Destroy(id) if *id == placements[0].0)));
        assert!(device
            .events
            .iter()
            .any(|e| matches!(e, Event::DropHeap(id) if *id == placements[0].1)));
        assert!(!device
            .events
            .iter()
            .any(|e| matches!(e, Event::DropHeap(id) if *id == placements[3].1)));
        slot0.clear(&mut device).unwrap();
        slot1.clear(&mut device).unwrap();
    }

    #[test]
    fn honors_alignment_memory_types_and_dedicated_fallback() {
        let mut device = MockDevice::new(false);
        let graph = graph(64);
        let mut compiler = GraphCompiler::default();
        let plan = compiler.compile(&graph).unwrap();
        let mut pool = SlotTransientPool::default();
        device.texture_req = Some(MemoryRequirements {
            size: 64,
            alignment: 128,
            memory_types: 2,
            requires_dedicated: false,
        });
        pool.prepare(&mut device, &graph, plan).unwrap();
        let masks = device
            .events
            .iter()
            .filter_map(|event| match event {
                Event::Heap(id, desc) => Some((*id, desc.memory_types)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            masks.iter().map(|(_, mask)| *mask).collect::<Vec<_>>(),
            [1, 2]
        );
        assert!(device.events.iter().any(|e| matches!(e, Event::Place(Physical::Texture(_), id, offset) if *id == masks[1].0 && offset % 128 == 0)));
        pool.clear(&mut device).unwrap();
        device.events.clear();
        device.texture_req.as_mut().unwrap().requires_dedicated = true;
        pool.prepare(&mut device, &graph, plan).unwrap();
        assert!(device
            .events
            .iter()
            .any(|e| matches!(e, Event::Allocate(Physical::Texture(_)))));
        assert!(!device
            .events
            .iter()
            .any(|e| matches!(e, Event::Place(Physical::Texture(_), ..))));
    }
}
