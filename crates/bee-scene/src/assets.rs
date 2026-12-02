use crate::{Error, MaterialId, MeshId, Result, TextureAssetId, Transform3, Vector3};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    pub uv: [f32; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum IndexBuffer {
    U16(Arc<[u16]>),
    U32(Arc<[u32]>),
}

impl IndexBuffer {
    pub fn len(&self) -> usize {
        match self {
            Self::U16(indices) => indices.len(),
            Self::U32(indices) => indices.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mesh {
    pub vertices: Arc<[Vertex]>,
    pub indices: IndexBuffer,
}

impl Mesh {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if self.vertices.len() > u32::MAX as usize {
            return Err(Error::Invalid("mesh vertex count"));
        }
        let count = self.indices.len();
        if count > u32::MAX as usize || count % 3 != 0 {
            return Err(Error::Invalid("triangle index count"));
        }
        for (i, vertex) in self.vertices.iter().enumerate() {
            if !vertex
                .position
                .into_iter()
                .chain(vertex.normal)
                .chain(vertex.tangent)
                .chain(vertex.uv)
                .all(f32::is_finite)
                || vertex.normal == [0.0; 3]
                || vertex.tangent[3].abs() != 1.0
            {
                return Err(Error::InvalidVertex(i));
            }
        }
        let check = |(i, index): (usize, u32)| {
            if index as usize >= self.vertices.len() {
                Err(Error::IndexOutOfBounds(i, index))
            } else {
                Ok(())
            }
        };
        match &self.indices {
            IndexBuffer::U16(indices) => indices
                .iter()
                .copied()
                .map(u32::from)
                .enumerate()
                .try_for_each(check),
            IndexBuffer::U32(indices) => indices.iter().copied().enumerate().try_for_each(check),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum TextureFormat {
    Rgba8Srgb,
    Rgba8Unorm,
    Rgba32Float,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextureAsset {
    pub extent: [u32; 2],
    pub format: TextureFormat,
    /// 从左上角开始逐行紧密排列。浮点纹素按小端序存放。
    pub pixels: Arc<[u8]>,
}

impl TextureAsset {
    pub(crate) fn validate(&self) -> Result<()> {
        let [width, height] = self.extent.map(|size| size as usize);
        let stride = match self.format {
            TextureFormat::Rgba8Srgb | TextureFormat::Rgba8Unorm => 4,
            TextureFormat::Rgba32Float => 16,
        };
        if width == 0
            || height == 0
            || width
                .checked_mul(height)
                .and_then(|size| size.checked_mul(stride))
                != Some(self.pixels.len())
        {
            return Err(Error::Invalid("texture extent or pixel data length"));
        }
        if self.format == TextureFormat::Rgba32Float
            && self.pixels.chunks_exact(4).any(|bytes| {
                let value = f32::from_le_bytes(bytes.try_into().unwrap());
                !value.is_finite() || value < 0.0
            })
        {
            return Err(Error::Invalid("floating-point texture texel"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Material {
    pub base_color: [f32; 4],
    pub emissive: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
    pub double_sided: bool,
    pub base_color_texture: Option<TextureAssetId>,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            base_color: [1.0; 4],
            emissive: [0.0; 3],
            metallic: 0.0,
            roughness: 0.5,
            double_sided: false,
            base_color_texture: None,
        }
    }
}

impl Material {
    pub(crate) fn validate(self) -> Result<()> {
        if ![self.base_color[3], self.metallic, self.roughness]
            .into_iter()
            .all(|value| (0.0..=1.0).contains(&value))
        {
            return Err(Error::Invalid("base color, metallic or roughness"));
        }
        // 第 1 版文件允许大于 1 的基础反照率。
        check_radiance([self.base_color[0], self.base_color[1], self.base_color[2]])?;
        check_radiance(self.emissive)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Light {
    Point {
        position: [f32; 3],
        intensity: [f32; 3],
    },
    /// `direction` 从光源指向场景。
    Directional {
        direction: [f32; 3],
        radiance: [f32; 3],
    },
    /// `edge_u` 和 `edge_v` 是从角点 `origin` 出发的完整边向量。
    RectArea {
        origin: [f32; 3],
        edge_u: [f32; 3],
        edge_v: [f32; 3],
        radiance: [f32; 3],
    },
}

impl Light {
    pub(crate) fn validate(self) -> Result<()> {
        match self {
            Self::Point {
                position,
                intensity,
            } => {
                if !position.into_iter().all(f32::is_finite) {
                    return Err(Error::Invalid("point light position"));
                }
                check_radiance(intensity)
            }
            Self::Directional {
                direction,
                radiance,
            } => {
                if !valid_direction(direction) {
                    return Err(Error::Invalid("directional light direction"));
                }
                check_radiance(radiance)
            }
            Self::RectArea {
                origin,
                edge_u,
                edge_v,
                radiance,
            } => {
                if !origin.into_iter().all(f32::is_finite)
                    || !valid_direction(edge_u)
                    || !valid_direction(edge_v)
                    || !valid_direction(
                        Vector3::from(edge_u)
                            .cross(Vector3::from(edge_v))
                            .to_array(),
                    )
                {
                    return Err(Error::Invalid("rectangular light geometry"));
                }
                check_radiance(radiance)
            }
        }
    }
}

pub(crate) fn valid_direction(vector: [f32; 3]) -> bool {
    let length_squared = Vector3::from(vector).square_length();
    length_squared.is_finite() && length_squared > 0.0
}

pub(crate) fn check_radiance(color: [f32; 3]) -> Result<()> {
    if color
        .into_iter()
        .all(|value| value.is_finite() && value >= 0.0)
    {
        Ok(())
    } else {
        Err(Error::Invalid("negative or non-finite radiance"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Environment {
    Constant([f32; 3]),
    Equirectangular(TextureAssetId),
}

impl Default for Environment {
    fn default() -> Self {
        Self::Constant([0.0; 3])
    }
}

impl Environment {
    pub(crate) fn texture(self) -> Option<TextureAssetId> {
        match self {
            Self::Constant(_) => None,
            Self::Equirectangular(id) => Some(id),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Instance {
    pub mesh: MeshId,
    pub material: MaterialId,
    pub transform: Transform3,
}

impl Instance {
    pub fn inverse_transform(self) -> Result<Transform3> {
        inverse_instance_transform(self.transform)
    }
}

/// 校验实例矩阵为有限、可逆的仿射变换，并返回其逆矩阵。
pub fn inverse_instance_transform(transform: Transform3) -> Result<Transform3> {
    if !transform.to_array().into_iter().all(f32::is_finite)
        || [transform.m14, transform.m24, transform.m34, transform.m44] != [0.0, 0.0, 0.0, 1.0]
        || !transform.determinant().is_finite()
    {
        return Err(Error::Invalid(
            "non-finite or non-affine instance transform",
        ));
    }
    transform
        .inverse()
        .filter(|inverse| inverse.to_array().into_iter().all(f32::is_finite))
        .ok_or(Error::Invalid("singular instance transform"))
}
