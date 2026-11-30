use project::{Axis, CoordinateSystem, Handedness};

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
