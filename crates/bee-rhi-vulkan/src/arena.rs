use bee_rhi::*;
use slotmap::{DefaultKey, Key, KeyData, SlotMap};
use std::marker::PhantomData;

pub(crate) trait ArenaId: Copy {
    fn from_parts(index: u32, generation: u32) -> Self;
    fn parts(self) -> (u32, u32);
}

macro_rules! ids {
    ($($id:ident),+) => {$(
        impl ArenaId for $id {
            fn from_parts(index: u32, generation: u32) -> Self {
                Self::from_parts(index, generation)
            }

            fn parts(self) -> (u32, u32) {
                self.parts()
            }
        }
    )+};
}

ids!(
    BufferId,
    TextureId,
    HeapId,
    SamplerId,
    PipelineId,
    BlasId,
    TlasId,
    TimelineId,
    QueryPoolId
);

pub(crate) struct Arena<I, T> {
    slots: SlotMap<DefaultKey, T>,
    id: PhantomData<I>,
}

impl<I, T> Default for Arena<I, T> {
    fn default() -> Self {
        Self {
            slots: SlotMap::new(),
            id: PhantomData,
        }
    }
}

impl<I: ArenaId, T> Arena<I, T> {
    pub fn insert(&mut self, value: T) -> I {
        let key = self.slots.insert(value).data().as_ffi();
        I::from_parts(key as u32, (key >> 32) as u32)
    }

    fn key(id: I) -> Option<DefaultKey> {
        let (index, generation) = id.parts();
        // SlotMap 的 FFI 恢复会将偶数代际置为奇数，先拒绝伪造的偶数值。
        (generation & 1 == 1)
            .then(|| KeyData::from_ffi((u64::from(generation) << 32) | u64::from(index)).into())
    }

    pub fn get(&self, id: I) -> Result<&T> {
        Self::key(id)
            .and_then(|key| self.slots.get(key))
            .ok_or_else(invalid_id)
    }

    pub fn get_mut(&mut self, id: I) -> Result<&mut T> {
        Self::key(id)
            .and_then(|key| self.slots.get_mut(key))
            .ok_or_else(invalid_id)
    }

    pub fn remove(&mut self, id: I) -> Result<T> {
        Self::key(id)
            .and_then(|key| self.slots.remove(key))
            .ok_or_else(invalid_id)
    }

    pub fn drain(&mut self) -> impl Iterator<Item = T> + '_ {
        self.slots.drain().map(|(_, value)| value)
    }
}

fn invalid_id() -> Error {
    Error::Invalid("unknown or expired resource handle".into())
}
