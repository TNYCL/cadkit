//! Outward enclosures used by both the search and the proof checker.

use std::ops::{Add, Mul, Sub};

use super::{Error, Point2, Result};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Interval {
    pub lo: f64,
    pub hi: f64,
}

impl Interval {
    pub const ZERO: Self = Self::exact(0.);
    pub const ONE: Self = Self::exact(1.);
    const WHOLE: Self = Self {
        lo: f64::NEG_INFINITY,
        hi: f64::INFINITY,
    };

    pub const fn exact(x: f64) -> Self {
        Self { lo: x, hi: x }
    }

    fn outward(lo: f64, hi: f64) -> Self {
        if lo.is_finite() && hi.is_finite() {
            Self {
                lo: lo.next_down(),
                hi: hi.next_up(),
            }
        } else {
            Self::WHOLE
        }
    }

    fn extrema(values: [f64; 4]) -> Self {
        if values.iter().any(|x| !x.is_finite()) {
            return Self::WHOLE;
        }
        Self::outward(
            values.into_iter().fold(f64::INFINITY, f64::min),
            values.into_iter().fold(f64::NEG_INFINITY, f64::max),
        )
    }

    pub fn finite(self) -> bool {
        self.lo.is_finite() && self.hi.is_finite() && self.lo <= self.hi
    }

    pub fn positive_div(self, rhs: Self) -> Result<Self> {
        if !self.finite() || !rhs.finite() || rhs.lo <= 0. {
            return Err(Error::Numeric);
        }
        if self == Self::ZERO || rhs == Self::ONE {
            return Ok(self);
        }
        let range = Self::extrema([
            self.lo / rhs.lo,
            self.lo / rhs.hi,
            self.hi / rhs.lo,
            self.hi / rhs.hi,
        ]);
        range.finite().then_some(range).ok_or(Error::Numeric)
    }

    pub fn hull(self, rhs: Self) -> Self {
        Self {
            lo: self.lo.min(rhs.lo),
            hi: self.hi.max(rhs.hi),
        }
    }

    pub fn mid(self) -> f64 {
        self.lo * 0.5 + self.hi * 0.5
    }

    pub fn magnitude(self) -> f64 {
        self.lo.abs().max(self.hi.abs())
    }

    pub fn sign(self) -> i8 {
        if !self.finite() {
            0
        } else if self.lo > 0. {
            1
        } else if self.hi < 0. {
            -1
        } else {
            0
        }
    }

    pub fn mix(self, rhs: Self, t: Self) -> Self {
        if self == rhs || t == Self::ZERO {
            self
        } else if t == Self::ONE {
            rhs
        } else {
            self * (Self::ONE - t) + rhs * t
        }
    }
}

impl Add for Interval {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        if self == Self::ZERO {
            rhs
        } else if rhs == Self::ZERO {
            self
        } else {
            Self::outward(self.lo + rhs.lo, self.hi + rhs.hi)
        }
    }
}

impl Sub for Interval {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        if self == Self::ZERO {
            Self {
                lo: -rhs.hi,
                hi: -rhs.lo,
            }
        } else if rhs == Self::ZERO {
            self
        } else if self.lo == self.hi && self == rhs && self.finite() {
            Self::ZERO
        } else {
            Self::outward(self.lo - rhs.hi, self.hi - rhs.lo)
        }
    }
}

impl Mul for Interval {
    type Output = Self;
    fn mul(self, rhs: Self) -> Self {
        if !self.finite() || !rhs.finite() {
            Self::WHOLE
        } else if self == Self::ZERO || rhs == Self::ZERO {
            Self::ZERO
        } else if self == Self::ONE {
            rhs
        } else if rhs == Self::ONE {
            self
        } else {
            Self::extrema([
                self.lo * rhs.lo,
                self.lo * rhs.hi,
                self.hi * rhs.lo,
                self.hi * rhs.hi,
            ])
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Point {
    pub x: Interval,
    pub y: Interval,
}

impl From<Point2> for Point {
    fn from(p: Point2) -> Self {
        Self {
            x: Interval::exact(p.x),
            y: Interval::exact(p.y),
        }
    }
}

impl Sub for Point {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self {
            x: self.x - rhs.x,
            y: self.y - rhs.y,
        }
    }
}

impl Point {
    pub fn mix(self, rhs: Self, t: Interval) -> Self {
        Self {
            x: self.x.mix(rhs.x, t),
            y: self.y.mix(rhs.y, t),
        }
    }

    pub fn hull(self, rhs: Self) -> Self {
        Self {
            x: self.x.hull(rhs.x),
            y: self.y.hull(rhs.y),
        }
    }

    pub fn mid(self) -> Point2 {
        Point2::new(self.x.mid(), self.y.mid())
    }

    pub fn dot(self, rhs: Self) -> Interval {
        self.x * rhs.x + self.y * rhs.y
    }

    pub fn cross(self, rhs: Self) -> Interval {
        self.x * rhs.y - self.y * rhs.x
    }

    pub fn normal(self) -> Self {
        Self {
            x: Interval::ZERO - self.y,
            y: self.x,
        }
    }

    pub fn bound(self) -> f64 {
        if !self.x.finite() || !self.y.finite() {
            return f64::INFINITY;
        }
        let x = self.x.magnitude();
        let y = self.y.magnitude();
        if x == 0. || y == 0. {
            x.max(y)
        } else {
            let scale = x.max(y);
            let ratio = (x.min(y) / scale).next_up();
            let unit = (1. + (ratio * ratio).next_up()).next_up().sqrt().next_up();
            (scale * unit).next_up()
        }
    }
}
