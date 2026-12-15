//! Family silhouettes for devices without a hardware model. Port of
//! `renderer/lib/device-3d/shape-profile.ts`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceShapePlatform {
    Ios,
    Android,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceShapeKind {
    Iphone,
    Ipad,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceShapeId {
    IosPhone,
    IosTablet,
    AndroidPhone,
    AndroidTablet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonEdge {
    Left,
    Right,
    Top,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapeButton {
    pub edge: ButtonEdge,
    pub offset: f64,
    pub length: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapeCamera {
    pub width: f64,
    pub height: f64,
    pub inset_x: f64,
    pub inset_y: f64,
    pub lens_radius: f64,
    pub lenses: &'static [(f64, f64)],
    pub flash: Option<(f64, f64)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceShapeProfile {
    pub id: DeviceShapeId,
    pub bezel: f64,
    pub body_radius: f64,
    pub screen_radius: f64,
    pub depth: f64,
    pub back_color: u32,
    pub buttons: &'static [ShapeButton],
    pub camera: ShapeCamera,
}

pub const IOS_PHONE_SHAPE: DeviceShapeProfile = DeviceShapeProfile {
    id: DeviceShapeId::IosPhone,
    bezel: 0.055,
    body_radius: 0.15,
    screen_radius: 0.105,
    depth: 0.085,
    back_color: 0x424b5d,
    buttons: &[
        ShapeButton { edge: ButtonEdge::Right, offset: 0.35, length: 0.3 },
        ShapeButton { edge: ButtonEdge::Left, offset: 0.48, length: 0.18 },
        ShapeButton { edge: ButtonEdge::Left, offset: 0.22, length: 0.18 },
    ],
    camera: ShapeCamera {
        width: 0.39,
        height: 0.44,
        inset_x: 0.25,
        inset_y: 0.29,
        lens_radius: 0.068,
        lenses: &[(-0.08, 0.095), (0.08, -0.095)],
        flash: Some((0.085, 0.11)),
    },
};

pub const IOS_TABLET_SHAPE: DeviceShapeProfile = DeviceShapeProfile {
    id: DeviceShapeId::IosTablet,
    bezel: 0.065,
    body_radius: 0.105,
    screen_radius: 0.045,
    depth: 0.055,
    back_color: 0x9ca5af,
    buttons: &[
        ShapeButton { edge: ButtonEdge::Top, offset: 0.5, length: 0.15 },
        ShapeButton { edge: ButtonEdge::Right, offset: 0.78, length: 0.13 },
        ShapeButton { edge: ButtonEdge::Right, offset: 0.58, length: 0.13 },
    ],
    camera: ShapeCamera {
        width: 0.19,
        height: 0.19,
        inset_x: 0.15,
        inset_y: 0.15,
        lens_radius: 0.045,
        lenses: &[(0.0, 0.0)],
        flash: None,
    },
};

pub const ANDROID_PHONE_SHAPE: DeviceShapeProfile = DeviceShapeProfile {
    id: DeviceShapeId::AndroidPhone,
    bezel: 0.035,
    body_radius: 0.115,
    screen_radius: 0.08,
    depth: 0.085,
    back_color: 0x344449,
    buttons: &[
        ShapeButton { edge: ButtonEdge::Right, offset: 0.2, length: 0.24 },
        ShapeButton { edge: ButtonEdge::Right, offset: 0.65, length: 0.32 },
    ],
    camera: ShapeCamera {
        width: 0.24,
        height: 0.47,
        inset_x: 0.18,
        inset_y: 0.29,
        lens_radius: 0.056,
        lenses: &[(0.0, 0.11), (0.0, -0.11)],
        flash: Some((0.1, 0.0)),
    },
};

pub const ANDROID_TABLET_SHAPE: DeviceShapeProfile =
    DeviceShapeProfile { id: DeviceShapeId::AndroidTablet, back_color: 0x697b80, ..IOS_TABLET_SHAPE };

#[derive(Debug, Clone, Copy, Default)]
pub struct DeviceShapeOptions<'a> {
    pub platform: Option<DeviceShapePlatform>,
    pub kind: Option<DeviceShapeKind>,
    pub name: Option<&'a str>,
    pub portrait_aspect: f64,
}

/// The simulator's kind or name identifies a family; renamed and unknown devices use the screen's
/// portrait aspect. Display rotation never changes the family.
pub fn resolve_device_shape(options: DeviceShapeOptions<'_>) -> &'static DeviceShapeProfile {
    let platform = options.platform.unwrap_or(DeviceShapePlatform::Ios);
    let name = options.name.unwrap_or("");
    let name_word = |words: &[&str]| {
        name.split(|c: char| !c.is_alphanumeric())
            .any(|word| words.iter().any(|candidate| word.eq_ignore_ascii_case(candidate)))
    };
    let named_tablet = options.kind == Some(DeviceShapeKind::Ipad) || name_word(&["ipad", "tablet"]);
    let named_phone = options.kind == Some(DeviceShapeKind::Iphone) || name_word(&["iphone", "phone"]);
    let wide = options.portrait_aspect.is_finite() && options.portrait_aspect >= 0.6;
    let tablet = named_tablet || (!named_phone && wide);
    if platform == DeviceShapePlatform::Android {
        if tablet { &ANDROID_TABLET_SHAPE } else { &ANDROID_PHONE_SHAPE }
    } else if tablet {
        &IOS_TABLET_SHAPE
    } else {
        &IOS_PHONE_SHAPE
    }
}
