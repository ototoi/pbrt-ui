use project::math::{Mat4, inverse};
use project::{Axis, CoordinateSystem, Handedness};

/// The change of basis an import bakes into every piece of geometry, node
/// transform, animation channel and skin. `C` maps the glTF file's
/// coordinates into the target scene's; a node's local matrix becomes
/// `C · M · C⁻¹` while vertices and local frames become `C · v`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BasisChange {
    matrix: [f64; 16],
    inverse: [f64; 16],
    determinant: f64,
}

impl BasisChange {
    pub(crate) fn identity() -> Self {
        Self {
            matrix: identity(),
            inverse: identity(),
            determinant: 1.,
        }
    }

    pub(crate) fn new(target: CoordinateSystem) -> Self {
        let matrix = axis_conversion(target);
        let determinant = determinant(matrix);
        let inverse = inverse(Mat4(matrix))
            .map(|inverse| inverse.0)
            .unwrap_or_else(identity);
        Self {
            matrix,
            inverse,
            determinant,
        }
    }

    pub(crate) fn is_identity(&self) -> bool {
        self.matrix == identity()
    }

    /// A reflection reverses the winding of every triangle.
    pub(crate) fn flips_winding(&self) -> bool {
        self.determinant < 0.
    }

    /// A point or a local frame (camera/light direction): `C · v`.
    pub(crate) fn point(&self, value: [f64; 3]) -> [f64; 3] {
        let m = self.matrix;
        [
            m[0] * value[0] + m[1] * value[1] + m[2] * value[2] + m[3],
            m[4] * value[0] + m[5] * value[1] + m[6] * value[2] + m[7],
            m[8] * value[0] + m[9] * value[1] + m[10] * value[2] + m[11],
        ]
    }

    /// A direction (normal/tangent): the linear part of `C`.
    pub(crate) fn vector(&self, value: [f64; 3]) -> [f64; 3] {
        let m = self.matrix;
        [
            m[0] * value[0] + m[1] * value[1] + m[2] * value[2],
            m[4] * value[0] + m[5] * value[1] + m[6] * value[2],
            m[8] * value[0] + m[9] * value[1] + m[10] * value[2],
        ]
    }

    /// A node's local matrix: `C · M · C⁻¹`.
    pub(crate) fn conjugate(&self, matrix: [f64; 16]) -> [f64; 16] {
        if self.is_identity() {
            return matrix;
        }
        Mat4(self.matrix)
            .compose(Mat4(matrix))
            .compose(Mat4(self.inverse))
            .0
    }

    /// A local frame that is not a node transform (the camera's glTF→pbrt
    /// flip): `C · M`. Conjugating it would rotate the camera twice.
    pub(crate) fn local_frame(&self, matrix: [f64; 16]) -> [f64; 16] {
        if self.is_identity() {
            return matrix;
        }
        Mat4(self.matrix).compose(Mat4(matrix)).0
    }

    /// The TRS of `C · (T·R·S) · C⁻¹`. The rotation map is linear on
    /// quaternions: the vector part turns by `det(C)·C` and `w` is kept, so
    /// adjacent animation keys keep their relative sign.
    pub(crate) fn trs(
        &self,
        translation: [f64; 3],
        rotation: [f64; 4],
        scale: [f64; 3],
    ) -> ([f64; 3], [f64; 4], [f64; 3]) {
        let sign = if self.flips_winding() { -1. } else { 1. };
        let vector = self.vector([rotation[0], rotation[1], rotation[2]]);
        let rotation = [
            sign * vector[0],
            sign * vector[1],
            sign * vector[2],
            rotation[3],
        ];
        let scaled = self.conjugate(Mat4::scale(scale[0], scale[1], scale[2]).0);
        (
            self.point(translation),
            rotation,
            [scaled[0], scaled[5], scaled[10]],
        )
    }
}

pub fn axis_conversion(target: CoordinateSystem) -> [f64; 16] {
    let up = target.up.vector();
    let dot = up[1];
    let mut rotation = if dot > 0.5 {
        identity()
    } else if dot < -0.5 {
        [
            1., 0., 0., 0., 0., -1., 0., 0., 0., 0., -1., 0., 0., 0., 0., 1.,
        ]
    } else if target.up == Axis::PosZ {
        [
            1., 0., 0., 0., 0., 0., -1., 0., 0., 1., 0., 0., 0., 0., 0., 1.,
        ]
    } else if target.up == Axis::NegZ {
        [
            1., 0., 0., 0., 0., 0., 1., 0., 0., -1., 0., 0., 0., 0., 0., 1.,
        ]
    } else if target.up == Axis::PosX {
        [
            0., 1., 0., 0., 0., 0., 1., 0., 1., 0., 0., 0., 0., 0., 0., 1.,
        ]
    } else {
        [
            0., -1., 0., 0., 0., 0., 1., 0., -1., 0., 0., 0., 0., 0., 0., 1.,
        ]
    };
    if target.handedness == Handedness::Left {
        for row in 0..4 {
            rotation[row * 4] = -rotation[row * 4];
        }
    }
    rotation
}

fn identity() -> [f64; 16] {
    [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ]
}

fn determinant(m: [f64; 16]) -> f64 {
    m[0] * (m[5] * m[10] - m[6] * m[9]) - m[1] * (m[4] * m[10] - m[6] * m[8])
        + m[2] * (m[4] * m[9] - m[5] * m[8])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversion_maps_up_and_handedness() {
        let z = axis_conversion(CoordinateSystem::new(Axis::PosZ, Handedness::Right));
        assert_eq!([z[1], z[5], z[9]], [0., 0., 1.]);
        assert_eq!([z[2], z[6], z[10]], [0., -1., 0.]);
        let left = axis_conversion(CoordinateSystem::new(Axis::PosY, Handedness::Left));
        assert_eq!(left[0], -1.);
        assert_eq!(left[5], 1.);
        assert_eq!(
            axis_conversion(CoordinateSystem::new(Axis::PosY, Handedness::Right)),
            identity()
        );
        let down = axis_conversion(CoordinateSystem::new(Axis::NegY, Handedness::Right));
        assert_eq!([down[1], down[5]], [0., -1.]);
        assert_eq!([down[0], down[4]], [1., 0.]);
    }

    fn determinant(m: [f64; 16]) -> f64 {
        m[0] * (m[5] * m[10] - m[6] * m[9]) - m[1] * (m[4] * m[10] - m[6] * m[8])
            + m[2] * (m[4] * m[9] - m[5] * m[8])
    }

    fn quaternion_matrix(q: [f64; 4]) -> Mat4 {
        let [x, y, z, w] = q;
        Mat4([
            1. - 2. * (y * y + z * z),
            2. * (x * y - z * w),
            2. * (x * z + y * w),
            0.,
            2. * (x * y + z * w),
            1. - 2. * (x * x + z * z),
            2. * (y * z - x * w),
            0.,
            2. * (x * z - y * w),
            2. * (y * z + x * w),
            1. - 2. * (x * x + y * y),
            0.,
            0.,
            0.,
            0.,
            1.,
        ])
    }

    #[test]
    fn trs_matches_the_conjugated_matrix_for_every_target() {
        let translation = [0.3, -1.2, 2.5];
        let rotation = [0.2, 0.5, -0.3, 0.8];
        let scale = [1.5, 0.75, 2.];
        let source = Mat4::translation(translation[0], translation[1], translation[2])
            .compose(quaternion_matrix(rotation))
            .compose(Mat4::scale(scale[0], scale[1], scale[2]));
        for up in Axis::ALL {
            for handedness in [Handedness::Right, Handedness::Left] {
                let basis = BasisChange::new(CoordinateSystem::new(up, handedness));
                let (t, r, s) = basis.trs(translation, rotation, scale);
                let actual = Mat4::translation(t[0], t[1], t[2])
                    .compose(quaternion_matrix(r))
                    .compose(Mat4::scale(s[0], s[1], s[2]))
                    .0;
                let expected = basis.conjugate(source.0);
                for (actual, expected) in actual.iter().zip(expected) {
                    assert!(
                        (actual - expected).abs() < 1e-12,
                        "{up:?} {handedness:?}: {actual} != {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn rotation_keys_keep_their_relative_sign() {
        let basis = BasisChange::new(CoordinateSystem::new(Axis::PosY, Handedness::Left));
        let first = [0., 0., 0.3, 0.9539392];
        let second = [0., 0., -0.3, -0.9539392];
        let (_, a, _) = basis.trs([0.; 3], first, [1.; 3]);
        let (_, b, _) = basis.trs([0.; 3], second, [1.; 3]);
        let dot = |a: [f64; 4], b: [f64; 4]| (0..4).map(|i| a[i] * b[i]).sum::<f64>();
        assert!(dot(first, second) < 0.);
        assert!(dot(a, b) < 0.);
    }

    #[test]
    fn signed_x_up_and_handedness_are_correct() {
        let pos = axis_conversion(CoordinateSystem::new(Axis::PosX, Handedness::Right));
        let neg = axis_conversion(CoordinateSystem::new(Axis::NegX, Handedness::Right));
        assert_eq!([pos[1], pos[4], pos[7]], [1., 0., 0.]);
        assert_eq!([neg[1], neg[4], neg[7]], [-1., 0., 0.]);
        for up in Axis::ALL {
            assert_eq!(
                determinant(axis_conversion(CoordinateSystem::new(
                    up,
                    Handedness::Right
                ))),
                1.
            );
            assert_eq!(
                determinant(axis_conversion(CoordinateSystem::new(up, Handedness::Left))),
                -1.
            );
        }
    }
}
