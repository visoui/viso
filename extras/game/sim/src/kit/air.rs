//! The air a stage draws: how it looks ([`Atmosphere`]), what falls through
//! it round the camera ([`Precipitation`]) and the wind that blows them.
//! They are inputs any writer sets, through the Kit's Presentation commands
//! (`kit.atmosphere`, `kit.precipitation`, `kit.wind`) or a plugin's
//! [`present`](crate::Plugin::present); the stage and the viewport read only
//! these, whatever decided them.

#[cfg(not(feature = "std"))]
use viso_behavior::FloatMath as _;
use viso_behavior::Value;
use viso_behavior::native::{
    NativeData, NativeError, NativeFunction, NativeType, NativeValue, Param, SchemaTy, Vec3,
};

/// The strongest wind, in m/s.
pub const MAX_WIND: f32 = 100.0;
/// How far round the camera precipitation falls at most, in metres.
pub const MAX_REACH: f32 = 100.0;

/// How the air looks: the colour the fog fades to, its density per metre
/// and the distance from the eye it starts at, and the sky's colour behind
/// everything. Colours are linear RGB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Atmosphere {
    pub fog: [f32; 3],
    pub density: f32,
    pub start: f32,
    pub sky: [f32; 3],
}

impl Atmosphere {
    pub const PATH: &'static str = "viso::game::kit::Atmosphere";

    /// A clear day.
    pub const CLEAR: Atmosphere = Atmosphere {
        fog: [0.55, 0.68, 0.85],
        density: 0.008,
        start: 0.0,
        sky: [0.55, 0.68, 0.85],
    };

    /// `self` when every part is finite and none negative.
    pub fn checked(self) -> Result<Atmosphere, NativeError> {
        let colour = |c: [f32; 3]| c.iter().all(|v| v.is_finite() && *v >= 0.0);
        let fine = colour(self.fog)
            && colour(self.sky)
            && self.density.is_finite()
            && self.density >= 0.0
            && self.start.is_finite()
            && self.start >= 0.0;
        if fine {
            Ok(self)
        } else {
            Err(NativeError::new(
                "an atmosphere's colours, density and start are finite and not negative",
            ))
        }
    }
}

impl NativeValue for Atmosphere {
    const TY: SchemaTy = SchemaTy::Value(Atmosphere::PATH);

    fn from_value(value: &Value) -> Option<Atmosphere> {
        let [fog, density, start, sky] = value.fields()? else {
            return None;
        };
        Some(Atmosphere {
            fog: Vec3::from_value(fog)?.to_array(),
            density: f32::from_value(density)?,
            start: f32::from_value(start)?,
            sky: Vec3::from_value(sky)?.to_array(),
        })
    }

    fn into_value(self) -> Value {
        Value::record([
            Vec3::from_array(self.fog).into_value(),
            self.density.into_value(),
            self.start.into_value(),
            Vec3::from_array(self.sky).into_value(),
        ])
    }
}

impl NativeData for Atmosphere {
    const PATH: &'static str = Atmosphere::PATH;
    const FIELDS: &'static [Param] = &[
        Param {
            name: "fog",
            ty: Vec3::TY,
        },
        Param {
            name: "density",
            ty: f32::TY,
        },
        Param {
            name: "start",
            ty: f32::TY,
        },
        Param {
            name: "sky",
            ty: Vec3::TY,
        },
    ];
    const TYPE: NativeType =
        NativeType::record("Atmosphere", Atmosphere::FIELDS, &ATMOSPHERE_METHODS);
}

pub(super) static ATMOSPHERE_METHODS: [NativeFunction; 2] = [
    viso_behavior::native!(fn "clear" |_cx| -> Atmosphere { Ok(Atmosphere::CLEAR) }).constant(),
    viso_behavior::native!(fn "new" |_cx, fog: Vec3, density: f32, start: f32, sky: Vec3| -> Atmosphere {
        Atmosphere { fog: fog.to_array(), density, start, sky: sky.to_array() }.checked()
    })
    .constant(),
];

/// What falls round the camera: rain and snow, each from 0 (none) to 1
/// (the most), within `reach` metres of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Precipitation {
    pub rain: f32,
    pub snow: f32,
    pub reach: f32,
}

impl Precipitation {
    pub const PATH: &'static str = "viso::game::kit::Precipitation";

    /// Nothing falls.
    pub const NONE: Precipitation = Precipitation {
        rain: 0.0,
        snow: 0.0,
        reach: 14.0,
    };

    /// Whether anything falls.
    pub fn falls(&self) -> bool {
        self.rain > 0.0 || self.snow > 0.0
    }

    /// `self` when its amounts are from 0 to 1 and its reach from 1 to
    /// [`MAX_REACH`] metres.
    pub fn checked(self) -> Result<Precipitation, NativeError> {
        let amount = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
        if amount(self.rain)
            && amount(self.snow)
            && self.reach.is_finite()
            && (1.0..=MAX_REACH).contains(&self.reach)
        {
            Ok(self)
        } else {
            Err(NativeError::new(
                "rain and snow are from 0 to 1, and their reach from 1 to 100 m",
            ))
        }
    }
}

impl Default for Precipitation {
    fn default() -> Precipitation {
        Precipitation::NONE
    }
}

impl NativeValue for Precipitation {
    const TY: SchemaTy = SchemaTy::Value(Precipitation::PATH);

    fn from_value(value: &Value) -> Option<Precipitation> {
        let [rain, snow, reach] = value.fields()? else {
            return None;
        };
        Some(Precipitation {
            rain: f32::from_value(rain)?,
            snow: f32::from_value(snow)?,
            reach: f32::from_value(reach)?,
        })
    }

    fn into_value(self) -> Value {
        Value::record([
            self.rain.into_value(),
            self.snow.into_value(),
            self.reach.into_value(),
        ])
    }
}

impl NativeData for Precipitation {
    const PATH: &'static str = Precipitation::PATH;
    const FIELDS: &'static [Param] = &[
        Param {
            name: "rain",
            ty: f32::TY,
        },
        Param {
            name: "snow",
            ty: f32::TY,
        },
        Param {
            name: "reach",
            ty: f32::TY,
        },
    ];
    const TYPE: NativeType = NativeType::record(
        "Precipitation",
        Precipitation::FIELDS,
        &PRECIPITATION_METHODS,
    );
}

pub(super) static PRECIPITATION_METHODS: [NativeFunction; 4] = [
    viso_behavior::native!(fn "none" |_cx| -> Precipitation { Ok(Precipitation::NONE) }).constant(),
    viso_behavior::native!(fn "rain" |_cx, amount: f32| -> Precipitation {
        Precipitation { rain: amount, ..Precipitation::NONE }.checked()
    })
    .constant(),
    viso_behavior::native!(fn "snow" |_cx, amount: f32| -> Precipitation {
        Precipitation { snow: amount, ..Precipitation::NONE }.checked()
    })
    .constant(),
    viso_behavior::native!(fn "new" |_cx, rain: f32, snow: f32, reach: f32| -> Precipitation {
        Precipitation { rain, snow, reach }.checked()
    })
    .constant(),
];

/// `wind` when it is finite and at most [`MAX_WIND`].
pub fn checked_wind(wind: Vec3) -> Result<[f32; 3], NativeError> {
    let w = wind.to_array();
    let speed = (w[0] * w[0] + w[1] * w[1] + w[2] * w[2]).sqrt();
    if speed.is_finite() && speed <= MAX_WIND {
        Ok(w)
    } else {
        Err(NativeError::new("a wind is finite and at most 100 m/s"))
    }
}
