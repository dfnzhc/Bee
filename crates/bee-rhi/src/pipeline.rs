use crate::{BindlessKind, Format};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShaderFormat {
    SpirV,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShaderStage {
    Vertex,
    Fragment,
    Compute,
    RayGeneration,
    Miss,
    ClosestHit,
    AnyHit,
    Intersection,
    Callable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShaderBinding {
    pub set: u32,
    pub slot: u32,
    pub kind: BindlessKind,
    /// `None` 表示运行时数组。
    pub count: Option<u32>,
}

#[derive(Clone, Copy, Debug)]
pub struct ShaderCode<'a> {
    pub bytes: &'a [u8],
    pub format: ShaderFormat,
    pub stage: ShaderStage,
    pub entry: &'a str,
    pub bindings: &'a [ShaderBinding],
    pub push_constant_size: u32,
}

#[derive(Clone, Copy, Debug)]
pub enum CompareOp {
    Never,
    Less,
    LessEqual,
    Equal,
    GreaterEqual,
    Greater,
    NotEqual,
    Always,
}

#[derive(Clone, Copy, Debug)]
pub struct DepthState {
    pub format: Format,
    pub compare: CompareOp,
    pub write: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlendMode {
    None,
    Alpha,
    Premultiplied,
}

#[derive(Clone, Copy, Debug)]
pub struct ColorTarget {
    pub format: Format,
    pub blend: BlendMode,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CullMode {
    #[default]
    None,
    Front,
    Back,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub enum FrontFace {
    #[default]
    CounterClockwise,
    Clockwise,
}

/// 顶点由着色器按索引读取，无需顶点属性布局。
#[derive(Clone, Copy, Debug)]
pub struct GraphicsPipelineDesc<'a> {
    pub vertex: ShaderCode<'a>,
    pub fragment: ShaderCode<'a>,
    pub colors: &'a [ColorTarget],
    pub depth: Option<DepthState>,
    pub cull_mode: CullMode,
    /// 光栅化空间中的正面绕序。
    pub front_face: FrontFace,
}

#[derive(Clone, Copy, Debug)]
pub struct HitGroup<'a> {
    pub closest_hit: Option<ShaderCode<'a>>,
    pub any_hit: Option<ShaderCode<'a>>,
    pub intersection: Option<ShaderCode<'a>>,
}

#[derive(Clone, Copy, Debug)]
pub struct RayTracingPipelineDesc<'a> {
    pub ray_gen: ShaderCode<'a>,
    pub miss: &'a [ShaderCode<'a>],
    pub hit_groups: &'a [HitGroup<'a>],
    pub callable: &'a [ShaderCode<'a>],
    pub max_recursion_depth: u32,
}

#[derive(Clone, Copy, Debug)]
pub enum PipelineDesc<'a> {
    Graphics(GraphicsPipelineDesc<'a>),
    Compute(ShaderCode<'a>),
    RayTracing(RayTracingPipelineDesc<'a>),
}

#[derive(Clone, Debug, Default)]
pub struct PipelineCache(pub Vec<u8>);
