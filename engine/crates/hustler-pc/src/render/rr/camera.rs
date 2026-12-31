//! The camera the engine drew the frame with, as Ray Reconstruction wants it.
//!
//! [`super::super::xefg`] finds it, as for the frames others are made of. It has to be asked on the thread that records the upscaler's call: which of the
//! engine's records is meant depends on what that thread is at.
//!
//! After Fidelity's `dlssfg.rs` (`larp-gpu`, GPL-3.0-or-later; LMB and those it credits).
use super::super::framegen::View;
use super::super::xefg;

/// Vectors are rows and a matrix stands to their right (DLSS-RR guide, 3.4.9), without the place within a pixel. With what the pass before it wants:
/// where the eye is, the axes in the world, the tangents of half the angles across and down, and the planes, near first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Camera {
    pub(crate) eye: [f64; 3],
    pub(crate) world_to_view: [[f32; 4]; 4],
    pub(crate) view_to_clip: [[f32; 4]; 4],
    pub(crate) right: [f32; 3],
    pub(crate) up: [f32; 3],
    pub(crate) back: [f32; 3],
    pub(crate) tan_half: [f32; 2],
    pub(crate) planes: [f32; 2],
}

impl Camera {
    /// The camera of the upscaler's call that this thread is recording. `None`: there is none that has the call's planes (whichever is said first)
    /// and its angle (radians), or the depth is not 1 at the near plane.
    pub(super) fn now(planes: [f32; 2], angle: f32, inverted: bool) -> Option<Camera> {
        inverted.then(|| Camera::of(&xefg::camera()?, planes, angle)).flatten()
    }

    fn of(its: &xefg::Camera, planes: [f32; 2], angle: f32) -> Option<Camera> {
        let v = View::of(its, planes, angle)?;
        let row = |i: usize| [0, 1, 2].map(|k| its.matrix[i][k]);
        let single = |m: &[[f64; 4]; 4]| m.map(|r| r.map(|v| v as f32));
        Some(Camera {
            eye: row(3).map(f64::from),
            world_to_view: single(&v.from_world),
            view_to_clip: single(&v.to_clip),
            right: row(0),
            up: row(1),
            back: row(2),
            tan_half: [0, 1].map(|i| (1.0 / v.to_clip[i][i]) as f32),
            planes: [v.near, v.far],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times(v: [f64; 4], m: &[[f32; 4]; 4]) -> [f64; 4] {
        [0, 1, 2, 3].map(|k| (0..4).map(|i| v[i] * f64::from(m[i][k])).sum())
    }

    /// Turned about the vertical axis, at a place far from the middle.
    #[test]
    fn a_point_ahead_is_in_the_middle_of_the_picture() {
        let (s, c) = 0.7f32.sin_cos();
        let matrix = [[c, 0.0, -s, 0.0], [0.0, 1.0, 0.0, 0.0], [s, 0.0, c, 0.0], [1200.5, 30.25, -845.0, 1.0]];
        let its = xefg::Camera { matrix, near: 0.1, far: 5000.0, fov_degrees: 50.0, aspect: 2.39 };
        let c = Camera::of(&its, [0.1, 5000.0], 50f32.to_radians()).unwrap();
        assert!((c.tan_half[1] - 25f32.to_radians().tan()).abs() < 1e-5 && (c.tan_half[0] / c.tan_half[1] - 2.39).abs() < 1e-3);
        assert_eq!(c.planes, [0.1, 5000.0]);
        for (away, depth) in [(0.1, 1.0), (5000.0, 0.0)] {
            // `away` in front of the eye, and as far up as the picture goes there.
            let up = away * f64::from(c.tan_half[1]);
            let at = [0, 1, 2].map(|k| c.eye[k] - away * f64::from(c.back[k]) + up * f64::from(c.up[k]));
            let clip = times(times([at[0], at[1], at[2], 1.0], &c.world_to_view), &c.view_to_clip);
            let [x, y, z] = [0, 1, 2].map(|k| clip[k] / clip[3]);
            assert!(x.abs() < 2e-3 && (y - 1.0).abs() < 2e-3 && (z - depth).abs() < 2e-3, "{away}: {x} {y} {z}");
        }
    }
}
