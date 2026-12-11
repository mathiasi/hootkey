// SPDX-License-Identifier: GPL-3.0-or-later
//! Qualcomm's facemap_3dmm (D-066) gives 265 parameters for the face in its
//! 128×128 crop: 219 identity and 39 expression weights of a 3D face with
//! 68 points, then pitch, yaw and roll, a 2D shift and a focal length. The
//! 68 points come from the mean face and the two bases, `meanFace.npy`,
//! `shapeBasis.npy` and `blendShape.npy`, as Qualcomm's `project_landmark`
//! makes them and as Spike N did. They follow the 300-W order that
//! [`crate::LANDMARKS`] describes.

#![forbid(unsafe_code)]

use std::f64::consts::{FRAC_PI_2, PI};

use thiserror::Error;

use crate::face::LANDMARKS;

/// The model's input is `SIZE`×`SIZE`.
pub const SIZE: usize = 128;
const IDENTITY: usize = 219;
const EXPRESSION: usize = 39;
/// The parameters the projection reads: the weights, three angles, the
/// shift and the focal length. The model gives 265; the last isn't used.
const USED: usize = IDENTITY + EXPRESSION + 6;
const VALUES: usize = 3 * LANDMARKS;

type Mat3 = [[f64; 3]; 3];

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum NpyError {
    #[error("not a version 1 .npy file")]
    Header,
    #[error("the .npy file holds {0}, not little-endian f32 in C order")]
    Type(String),
    #[error("the .npy file's shape can't be read from {0}")]
    Shape(String),
    #[error("the .npy file's shape wants {want} bytes of values, and it has {have}")]
    Length { want: usize, have: usize },
}

/// The shape a .npy header declares: `(204,)` is `[204]`, `(2, 3)` is
/// `[2, 3]`, `()` is `[]`.
fn npy_shape(head: &str) -> Option<Vec<usize>> {
    let rest = head.get(head.find("'shape':")? + 8..)?;
    let open = rest.find('(')? + 1;
    let close = open + rest.get(open..)?.find(')')?;
    rest.get(open..close)?
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|d| d.parse().ok())
        .collect()
}

/// A .npy file's shape and values.
#[derive(Clone, Debug, PartialEq)]
pub struct Npy {
    pub shape: Vec<usize>,
    pub values: Vec<f32>,
}

/// A version 1 .npy file of little-endian f32 in C order. The payload
/// must be exactly what the shape declares.
pub fn npy_f32(bytes: &[u8]) -> Result<Npy, NpyError> {
    if bytes.len() < 10 || &bytes[..6] != b"\x93NUMPY" || bytes[6] != 1 {
        return Err(NpyError::Header);
    }
    let len = usize::from(u16::from_le_bytes([bytes[8], bytes[9]]));
    let head = bytes.get(10..10 + len).ok_or(NpyError::Header)?;
    let head = String::from_utf8_lossy(head);
    if !head.contains("'<f4'") || !head.contains("'fortran_order': False") {
        return Err(NpyError::Type(head.trim().to_owned()));
    }
    let shape = npy_shape(&head).ok_or_else(|| NpyError::Shape(head.trim().to_owned()))?;
    let n = shape
        .iter()
        .try_fold(1usize, |acc, &d| acc.checked_mul(d))
        .ok_or_else(|| NpyError::Shape(head.trim().to_owned()))?;
    let body = &bytes[10 + len..];
    let want = n
        .checked_mul(4)
        .ok_or_else(|| NpyError::Shape(head.trim().to_owned()))?;
    if body.len() != want {
        return Err(NpyError::Length {
            want,
            have: body.len(),
        });
    }
    let values = body
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect();
    Ok(Npy { shape, values })
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum BasesError {
    #[error("{name} has {have} values; it should have {want}")]
    Size {
        name: &'static str,
        have: usize,
        want: usize,
    },
    #[error("{0} has a value that isn't a finite number")]
    NotFinite(&'static str),
    #[error("{name}'s shape is {shape:?}; it should be [{rows}, {cols}], or [{}] flat", rows * cols)]
    Layout {
        name: &'static str,
        shape: Vec<usize>,
        rows: usize,
        cols: usize,
    },
}

/// `rows` rows of `cols`, in C order: so shaped, or flat. Another shape of
/// as many values, such as the two swapped, would read wrongly.
fn layout(name: &'static str, npy: Npy, rows: usize, cols: usize) -> Result<Vec<f32>, BasesError> {
    if npy.shape == [rows, cols] || npy.shape == [rows * cols] {
        Ok(npy.values)
    } else {
        Err(BasesError::Layout {
            name,
            shape: npy.shape,
            rows,
            cols,
        })
    }
}

/// The 3D face the parameters weigh: its mean and its two bases.
#[derive(Clone, Debug, PartialEq)]
pub struct Face3dmm {
    /// 68 points of x, y and z.
    mean: Vec<f32>,
    /// 204 rows of 219 identity weights.
    shape: Vec<f32>,
    /// 204 rows of 39 expression weights.
    blend: Vec<f32>,
}

impl Face3dmm {
    pub fn new(mean: Vec<f32>, shape: Vec<f32>, blend: Vec<f32>) -> Result<Self, BasesError> {
        for (name, v, want) in [
            ("meanFace", &mean, VALUES),
            ("shapeBasis", &shape, VALUES * IDENTITY),
            ("blendShape", &blend, VALUES * EXPRESSION),
        ] {
            if v.len() != want {
                return Err(BasesError::Size {
                    name,
                    have: v.len(),
                    want,
                });
            }
            if !v.iter().all(|x| x.is_finite()) {
                return Err(BasesError::NotFinite(name));
            }
        }
        Ok(Self { mean, shape, blend })
    }

    /// From the three .npy files, each checked for its layout: the mean as
    /// 68 points of 3, the bases as 204 rows of 219 and 39 weights.
    /// Qualcomm's files are flat.
    pub fn from_npy(mean: Npy, shape: Npy, blend: Npy) -> Result<Self, BasesError> {
        Self::new(
            layout("meanFace", mean, LANDMARKS, 3)?,
            layout("shapeBasis", shape, VALUES, IDENTITY)?,
            layout("blendShape", blend, VALUES, EXPRESSION)?,
        )
    }

    /// The 68 points for the model's parameters, in its input's pixels
    /// with the origin at the centre ([`crate::frame::Crop::to_frame`]
    /// takes them to the frame). None if there are too few parameters or
    /// a point isn't a finite number.
    pub fn project(&self, params: &[f32]) -> Option<[[f32; 2]; LANDMARKS]> {
        let o = params.get(..USED)?;
        let p = |i: usize| f64::from(o[i]);
        let base = IDENTITY + EXPRESSION;
        let (pitch, yaw, roll) = (
            p(base) * FRAC_PI_2,
            p(base + 1) * FRAC_PI_2,
            p(base + 2) * FRAC_PI_2,
        );
        let (tx, ty, tz) = (p(base + 3) * 60.0, p(base + 4) * 60.0, 500.0);
        let f = p(base + 5) * 150.0 + 450.0;
        // Yaw, pitch, a half turn about x, then roll, each angle negated,
        // as Qualcomm's.
        let r = mul(&ry(-yaw), &mul(&rx(-pitch), &mul(&rx(-PI), &rz(-roll))));
        let id: Vec<f64> = o[..IDENTITY].iter().map(|w| f64::from(*w) * 3.0).collect();
        let ex: Vec<f64> = o[IDENTITY..base]
            .iter()
            .map(|w| f64::from(*w) * 0.5 + 0.5)
            .collect();
        let mut out = [[0f32; 2]; LANDMARKS];
        for (v, q) in out.iter_mut().enumerate() {
            let mut point = [0f64; 3];
            for (k, pk) in point.iter_mut().enumerate() {
                let row = 3 * v + k;
                let shape = &self.shape[row * IDENTITY..(row + 1) * IDENTITY];
                let blend = &self.blend[row * EXPRESSION..(row + 1) * EXPRESSION];
                *pk = f64::from(self.mean[row])
                    + shape
                        .iter()
                        .zip(&id)
                        .map(|(b, w)| f64::from(*b) * w)
                        .sum::<f64>()
                    + blend
                        .iter()
                        .zip(&ex)
                        .map(|(b, w)| f64::from(*b) * w)
                        .sum::<f64>();
            }
            let turned = apply(&r, point);
            *q = [
                ((turned[0] + tx) * f / tz) as f32,
                ((turned[1] + ty) * f / tz) as f32,
            ];
            if !q.iter().all(|c| c.is_finite()) {
                return None;
            }
        }
        Some(out)
    }
}

fn rx(a: f64) -> Mat3 {
    let (s, c) = a.sin_cos();
    [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]]
}

fn ry(a: f64) -> Mat3 {
    let (s, c) = a.sin_cos();
    [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]]
}

fn rz(a: f64) -> Mat3 {
    let (s, c) = a.sin_cos();
    [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
}

fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    let mut m = [[0.0; 3]; 3];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    m
}

fn apply(m: &Mat3, p: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn npy(shape: &str, values: &[f32]) -> Vec<u8> {
        let mut head = format!("{{'descr': '<f4', 'fortran_order': False, 'shape': {shape}, }}");
        while (10 + head.len() + 1) % 64 != 0 {
            head.push(' ');
        }
        head.push('\n');
        let mut b = b"\x93NUMPY\x01\x00".to_vec();
        b.extend(u16::try_from(head.len()).unwrap().to_le_bytes());
        b.extend(head.bytes());
        for v in values {
            b.extend(v.to_le_bytes());
        }
        b
    }

    #[test]
    fn npy_files_are_read_by_their_shape() {
        assert_eq!(
            npy_f32(&npy("(3,)", &[1.0, -2.5, 3.0])).unwrap(),
            Npy {
                shape: vec![3],
                values: vec![1.0, -2.5, 3.0]
            }
        );
        let square = npy_f32(&npy("(2, 2)", &[1.0, 2.0, 3.0, 4.0])).unwrap();
        assert_eq!((square.shape, square.values.len()), (vec![2, 2], 4));
        assert_eq!(
            npy_f32(&npy("(3,)", &[1.0, 2.0])),
            Err(NpyError::Length { want: 12, have: 8 })
        );
        assert_eq!(npy_f32(b"\x93NUMPY\x02\x00"), Err(NpyError::Header));
        let mut f8 = npy("(1,)", &[1.0]);
        let at = f8.windows(3).position(|w| w == b"<f4").unwrap();
        f8[at + 2] = b'8';
        assert!(matches!(npy_f32(&f8), Err(NpyError::Type(_))));
        assert_eq!(npy_shape("{'shape': (), }"), Some(vec![]));
        assert_eq!(npy_shape("{'shape': )(204, }"), None);
        assert_eq!(npy_shape("{'shape': (2, x), }"), None);
    }

    /// A 3DMM whose bases are zero, so its points are the mean's.
    fn flat(mean: Vec<f32>) -> Face3dmm {
        Face3dmm::new(
            mean,
            vec![0.0; VALUES * IDENTITY],
            vec![0.0; VALUES * EXPRESSION],
        )
        .unwrap()
    }

    fn mean() -> Vec<f32> {
        (0..LANDMARKS)
            .flat_map(|v| [v as f32 - 34.0, (v % 7) as f32 * 3.0, 10.0])
            .collect()
    }

    /// No turn, no shift, a focal length of 500 at 500 mm.
    fn straight() -> Vec<f32> {
        let mut o = vec![0.0; 265];
        o[IDENTITY + EXPRESSION + 5] = 1.0 / 3.0;
        o
    }

    #[test]
    fn facing_the_camera_the_points_are_the_means_with_y_down() {
        let m = mean();
        let pts = flat(m.clone()).project(&straight()).unwrap();
        for (v, p) in pts.iter().enumerate() {
            assert!((p[0] - m[3 * v]).abs() < 1e-4, "{v}: {p:?}");
            assert!((p[1] + m[3 * v + 1]).abs() < 1e-4, "{v}: {p:?}");
        }
    }

    #[test]
    fn the_bases_and_the_angles_move_the_points() {
        let m = mean();
        // Identity weight 0 moves every point's x by 1 per unit of basis,
        // times 3; expression weights centre on 0.5.
        let mut shape = vec![0.0; VALUES * IDENTITY];
        let mut blend = vec![0.0; VALUES * EXPRESSION];
        for v in 0..LANDMARKS {
            shape[(3 * v) * IDENTITY] = 1.0;
            blend[(3 * v + 1) * EXPRESSION] = 2.0;
        }
        let face = Face3dmm::new(m.clone(), shape, blend).unwrap();
        let mut o = straight();
        o[0] = 0.5;
        let p = face.project(&o).unwrap();
        assert!((p[0][0] - (m[0] + 1.5)).abs() < 1e-4, "{:?}", p[0]);
        assert!((p[0][1] + (m[1] + 1.0)).abs() < 1e-4, "{:?}", p[0]);
        // A quarter turn of yaw, 1 in the parameter: x comes from z.
        let mut o = straight();
        o[IDENTITY + EXPRESSION + 1] = 1.0;
        let p = flat(m.clone()).project(&o).unwrap();
        assert!((p[5][0].abs() - m[17]).abs() < 1e-3, "{:?}", p[5]);
        // A shift of 1 is 60 mm, 60 pixels at this focal length.
        let mut o = straight();
        o[IDENTITY + EXPRESSION + 3] = 1.0;
        let p = flat(m.clone()).project(&o).unwrap();
        assert!((p[0][0] - (m[0] + 60.0)).abs() < 1e-3);
    }

    #[test]
    fn short_or_bad_parameters_and_bases_are_refused() {
        let face = flat(mean());
        assert!(face.project(&[0.0; 263]).is_none());
        let mut o = straight();
        o[3] = f32::NAN;
        let mut shape = vec![0.0; VALUES * IDENTITY];
        shape[0] = 1.0;
        let face = Face3dmm::new(mean(), shape, vec![0.0; VALUES * EXPRESSION]).unwrap();
        assert!(face.project(&o).is_none());
        assert_eq!(
            Face3dmm::new(vec![0.0; 3], vec![], vec![]),
            Err(BasesError::Size {
                name: "meanFace",
                have: 3,
                want: VALUES
            })
        );
        let mut m = mean();
        m[0] = f32::INFINITY;
        assert_eq!(
            Face3dmm::new(
                m,
                vec![0.0; VALUES * IDENTITY],
                vec![0.0; VALUES * EXPRESSION]
            ),
            Err(BasesError::NotFinite("meanFace"))
        );
    }

    #[test]
    fn the_bases_are_flat_or_rows_of_weights_never_swapped() {
        let npy = |shape: &[usize], n: usize| Npy {
            shape: shape.to_vec(),
            values: vec![0.0; n],
        };
        let (s, b) = (VALUES * IDENTITY, VALUES * EXPRESSION);
        // Qualcomm's files are flat.
        assert!(Face3dmm::from_npy(npy(&[VALUES], VALUES), npy(&[s], s), npy(&[b], b)).is_ok());
        assert!(
            Face3dmm::from_npy(
                npy(&[LANDMARKS, 3], VALUES),
                npy(&[VALUES, IDENTITY], s),
                npy(&[VALUES, EXPRESSION], b)
            )
            .is_ok()
        );
        // As many values, the dimensions swapped.
        assert_eq!(
            Face3dmm::from_npy(
                npy(&[VALUES], VALUES),
                npy(&[IDENTITY, VALUES], s),
                npy(&[b], b)
            ),
            Err(BasesError::Layout {
                name: "shapeBasis",
                shape: vec![IDENTITY, VALUES],
                rows: VALUES,
                cols: IDENTITY
            })
        );
    }
}
