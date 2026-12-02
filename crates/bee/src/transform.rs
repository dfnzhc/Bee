use bee_scene::{inverse_instance_transform, Angle, Transform3, Vector3};

pub const AXES: [Vector3; 3] = [
    Vector3::new(1.0, 0.0, 0.0),
    Vector3::new(0.0, 1.0, 0.0),
    Vector3::new(0.0, 0.0, 1.0),
];

#[derive(Clone, Copy, Debug)]
pub struct TransformEdit {
    pub matrix: Transform3,
    pub components: Option<Components>,
}

#[derive(Clone, Copy, Debug)]
pub struct Components {
    pub degrees: [f32; 3],
    pub scale: [f32; 3],
}

#[derive(Clone, Copy)]
pub enum Field {
    Position,
    Rotation,
    Scale,
}

impl TransformEdit {
    pub fn from_matrix(matrix: Transform3) -> Self {
        Self {
            matrix,
            components: Components::decompose(matrix),
        }
    }

    pub fn position(self) -> Vector3 {
        Vector3::new(self.matrix.m41, self.matrix.m42, self.matrix.m43)
    }

    pub fn values(self, field: Field) -> Option<[f32; 3]> {
        match field {
            Field::Position => Some(self.position().to_array()),
            Field::Rotation => self.components.map(|components| components.degrees),
            Field::Scale => self.components.map(|components| components.scale),
        }
    }

    pub fn with_position(self, position: Vector3) -> Result<Self, &'static str> {
        // 移动保留原线性部分，包括已有矩阵中的剪切。
        let mut matrix = self.matrix;
        [matrix.m41, matrix.m42, matrix.m43] = position.to_array();
        Self::validated(matrix, self.components)
    }

    pub fn rotated(
        self,
        axis: usize,
        radians: f32,
        local: bool,
        reference: Self,
    ) -> Result<Self, &'static str> {
        let mut components = self.components.ok_or("Rotation is read-only.")?;
        if axis >= AXES.len() || !radians.is_finite() {
            return Err("Invalid axis or rotation angle.");
        }
        let rotation = components.rotation();
        let delta = axis_rotation(axis, radians);
        let rotation = if local {
            delta.then(&rotation)
        } else {
            rotation.then(&delta)
        };
        components.degrees =
            euler_degrees(rotation, reference.components.unwrap_or(components).degrees);
        let matrix = if radians == 0.0 {
            self.matrix
        } else {
            components.compose_basis(self.position(), rotation)
        };
        Self::validated(matrix, Some(components))
    }

    pub fn scaled(self, axis: Option<usize>, factor: f32) -> Result<Self, &'static str> {
        let mut components = self.components.ok_or("Scale is read-only.")?;
        if axis.is_some_and(|axis| axis >= AXES.len()) || !factor.is_finite() {
            return Err("Invalid axis or scale factor.");
        }
        let smallest = match axis {
            Some(index) => components.scale[index].abs(),
            None => components
                .scale
                .into_iter()
                .map(f32::abs)
                .fold(f32::INFINITY, f32::min),
        };
        // 等比拖动用同一个下限，避免各轴在接近零时先后停止。
        let factor = factor.max(smallest.min(1.0e-4) / smallest);
        if factor == 1.0 {
            return Ok(self);
        }
        for (index, scale) in components.scale.iter_mut().enumerate() {
            if axis.is_none_or(|axis| axis == index) {
                *scale *= factor;
            }
        }
        self.with_components(components)
    }

    pub fn with_field(self, field: Field, axis: usize, value: f32) -> Result<Self, &'static str> {
        if axis >= AXES.len() {
            return Err("Invalid axis.");
        }
        if !value.is_finite() {
            return Err("Enter a finite number.");
        }
        let mut values = self
            .values(field)
            .ok_or("Rotation and scale are read-only.")?;
        if values[axis] == value {
            return Ok(self);
        }
        values[axis] = value;
        match field {
            Field::Position => self.with_position(Vector3::from(values)),
            Field::Rotation | Field::Scale => {
                let mut components = self.components.unwrap();
                match field {
                    Field::Rotation => components.degrees = values,
                    _ => components.scale = values,
                }
                self.with_components(components)
            }
        }
    }

    fn with_components(self, components: Components) -> Result<Self, &'static str> {
        if components.scale.contains(&0.0) {
            return Err("Scale cannot be zero.");
        }
        Self::validated(components.compose(self.position()), Some(components))
    }

    fn validated(matrix: Transform3, components: Option<Components>) -> Result<Self, &'static str> {
        inverse_instance_transform(matrix)
            .map_err(|_| "The transform must be finite and invertible.")?;
        Ok(Self { matrix, components })
    }
}

impl Components {
    fn decompose(matrix: Transform3) -> Option<Self> {
        let rows = AXES.map(|axis| matrix.transform_vector3d(axis));
        let mut scale = rows.map(|v| v.x.hypot(v.y).hypot(v.z));
        if scale.iter().any(|v| !v.is_finite() || *v == 0.0) {
            return None;
        }
        let [mut x, y, z] = std::array::from_fn(|axis| rows[axis] / scale[axis]);
        if x.cross(y).dot(z) < 0.0 {
            // 重新加载镜像矩阵时固定把负号分给 X，编辑中保留原分配。
            x = -x;
            scale[0] = -scale[0];
        }
        let rotation = Transform3::new(
            x.x, x.y, x.z, 0.0, y.x, y.y, y.z, 0.0, z.x, z.y, z.z, 0.0, 0.0, 0.0, 0.0, 1.0,
        );
        let components = Self {
            degrees: euler_degrees(rotation, [0.0; 3]),
            scale,
        };
        // 核对每根归一化轴，避免非等比缩放掩盖某一轴的剪切。
        let rebuilt = components.rotation();
        [x, y, z]
            .into_iter()
            .zip(AXES)
            .all(|(row, axis)| (rebuilt.transform_vector3d(axis) - row).square_length() <= 1.0e-10)
            .then_some(components)
    }

    pub fn rotation(self) -> Transform3 {
        // euclid 的 then 按应用顺序组合，依次绕 X、Y、Z。
        let [x, y, z] = std::array::from_fn(|axis| {
            axis_rotation(axis, (self.degrees[axis] % 360.0).to_radians())
        });
        x.then(&y).then(&z)
    }

    fn compose(self, position: Vector3) -> Transform3 {
        self.compose_basis(position, self.rotation())
    }

    fn compose_basis(self, position: Vector3, rotation: Transform3) -> Transform3 {
        let [x, y, z] = self.scale;
        Transform3::scale(x, y, z)
            .then(&rotation)
            .then_translate(position)
    }
}

pub(crate) fn axis_rotation(axis: usize, radians: f32) -> Transform3 {
    let Vector3 { x, y, z, .. } = AXES[axis];
    Transform3::rotation(x, y, z, Angle::radians(radians))
}

fn euler_degrees(r: Transform3, reference: [f32; 3]) -> [f32; 3] {
    let reference = reference.map(|degrees| {
        if degrees.abs() > 3600.0 {
            degrees % 360.0
        } else {
            degrees
        }
    });
    let cos_y = r.m11.hypot(r.m12);
    let y = (-r.m13).atan2(cos_y).to_degrees();
    let nearest = |angles: [f32; 3]| {
        std::array::from_fn(|axis| {
            let delta = (angles[axis] - reference[axis] % 360.0 + 180.0).rem_euclid(360.0) - 180.0;
            reference[axis] + delta
        })
    };
    if cos_y < 1.0e-6 {
        // 万向节锁时保留先前的 Z，解出同一方向对应的 X。
        let sign = y.signum();
        let x = (sign * r.m21).atan2(r.m22).to_degrees();
        return nearest([x + sign * (reference[2] % 360.0), y, reference[2] % 360.0]);
    }
    let x = r.m23.atan2(r.m33).to_degrees();
    let z = r.m12.atan2(r.m11).to_degrees();
    let primary = nearest([x, y, z]);
    let alternate = nearest([x + 180.0, 180.0 - y, z + 180.0]);
    let distance = |angles: [f32; 3]| {
        (0..3)
            .map(|axis| (angles[axis] - reference[axis]).powi(2))
            .sum::<f32>()
    };
    if distance(primary) <= distance(alternate) {
        primary
    } else {
        alternate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decomposition_round_trips_non_uniform_and_mirrored_transforms() {
        for degrees in [
            [23.0, -72.0, 154.0],
            [20.0, 90.0, 30.0],
            [20.0, -90.0, 30.0],
        ] {
            let position = Vector3::new(1.0, 2.0, 3.0);
            for scale in [[2.0, 0.25, 3.0], [2.0, -0.25, 3.0]] {
                let matrix = Components { degrees, scale }.compose(position);
                let edit = TransformEdit::from_matrix(matrix);
                let components = edit.components.unwrap();
                assert_eq!(components.scale[0].signum(), scale[1].signum());
                for (a, b) in matrix
                    .to_array()
                    .into_iter()
                    .zip(components.compose(position).to_array())
                {
                    assert!((a - b).abs() < 1.0e-5, "{degrees:?}: {a} != {b}");
                }
            }
        }
    }

    #[test]
    fn editing_rejects_invalid_values_and_preserves_shear_when_moving() {
        let edit = TransformEdit::from_matrix(Transform3::identity());
        assert!(edit.with_field(Field::Rotation, 0, f32::NAN).is_err());
        assert!(edit.with_field(Field::Position, 1, f32::INFINITY).is_err());
        assert!(edit.with_field(Field::Scale, 1, -0.0).is_err());

        let mut shear = Transform3::identity();
        shear.m12 = 0.25;
        let edit = TransformEdit::from_matrix(shear);
        assert!(edit.components.is_none());
        assert!(edit.with_field(Field::Rotation, 0, 30.0).is_err());
        let moved = edit.with_field(Field::Position, 2, 5.0).unwrap();
        shear.m43 = 5.0;
        assert_eq!(moved.matrix, shear);
    }
}
