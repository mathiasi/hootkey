// SPDX-License-Identifier: GPL-3.0-or-later

use crate::geometry::{MonitorId, Point, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    Accessibility,
    Vision,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Button,
    Link,
    MenuItem,
    Tab,
    CheckBox,
    RadioButton,
    ComboBox,
    Edit,
    ListItem,
    TreeItem,
    Other,
}

/// Something a hint can point at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Element {
    pub monitor: MonitorId,
    pub bounds: Rect,
    pub click_point: Point,
    pub source: Source,
    /// 1.0 for accessibility elements, the model score for vision.
    pub confidence: f32,
    pub role: Role,
}
