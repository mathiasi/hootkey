// SPDX-License-Identifier: GPL-3.0-or-later
//! Boxes that something else found, such as a network in Python, scored in
//! the detector's place (`run --boxes`): the same merge, targets and extras
//! for both.

use std::collections::BTreeMap;
use std::path::Path;

use hootkey_core::Rect;
use hootkey_core::merge::VisionBox;
use serde::{Deserialize, Serialize};

/// One file of boxes, over any number of images.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Boxes {
    /// What found them, for the report.
    pub name: String,
    /// `[x, y, width, height, confidence]` in the image's own pixels, by
    /// `<dataset's folder>/<file name>`.
    pub images: BTreeMap<String, Vec<[f32; 5]>>,
}

impl Boxes {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// One image's boxes, to be clicked in the middle. An image the file
    /// doesn't name is an error: nothing found is an empty list.
    pub fn of(&self, dataset: &str, file: &str) -> Result<Vec<VisionBox>, String> {
        let key = format!("{dataset}/{file}");
        let found = self
            .images
            .get(&key)
            .ok_or_else(|| format!("{}: no boxes for {key}", self.name))?;
        found
            .iter()
            .map(|&[x, y, w, h, confidence]| {
                if [x, y, w, h, confidence].iter().any(|v| !v.is_finite()) || w < 0.0 || h < 0.0 {
                    return Err(format!("{}: a bad box in {key}", self.name));
                }
                let bounds = Rect::new(
                    x.round() as i32,
                    y.round() as i32,
                    (w.round() as u32).max(1),
                    (h.round() as u32).max(1),
                );
                Ok(VisionBox {
                    bounds,
                    click_point: bounds.center(),
                    confidence,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use hootkey_core::Point;

    use super::*;

    fn boxes(list: Vec<[f32; 5]>) -> Boxes {
        Boxes {
            name: "net".into(),
            images: BTreeMap::from([("run/m0.png".to_string(), list)]),
        }
    }

    #[test]
    fn a_box_is_clicked_in_its_middle() {
        let got = boxes(vec![[10.2, 20.0, 39.6, 20.0, 0.7]])
            .of("run", "m0.png")
            .unwrap();
        assert_eq!(got[0].bounds, Rect::new(10, 20, 40, 20));
        assert_eq!(got[0].click_point, Point::new(30, 30));
    }

    #[test]
    fn an_image_without_a_list_or_a_box_that_is_no_number_is_an_error() {
        let b = boxes(vec![[0.0, 0.0, f32::NAN, 5.0, 0.7]]);
        assert!(b.of("run", "m1.png").is_err());
        assert!(b.of("run", "m0.png").is_err());
        assert_eq!(boxes(Vec::new()).of("run", "m0.png"), Ok(Vec::new()));
    }
}
