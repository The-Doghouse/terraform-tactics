//! [`Vec2Fx`]: a 2D vector of [`Fx`].

use crate::scalar::Fx;
use crate::sqrt::isqrt_u128;
use core::ops::{Add, AddAssign, Div, DivAssign, Mul, MulAssign, Neg, Sub, SubAssign};
use serde::{Deserialize, Serialize};

/// A 2D vector of [`Fx`]. Screen convention: +x right, +y **down** (matches the terrain grid).
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Vec2Fx {
    /// Horizontal component.
    pub x: Fx,
    /// Vertical component (+y is down).
    pub y: Fx,
}

impl Vec2Fx {
    /// (0, 0).
    pub const ZERO: Vec2Fx = Vec2Fx::new(Fx::ZERO, Fx::ZERO);
    /// (1, 0).
    pub const X: Vec2Fx = Vec2Fx::new(Fx::ONE, Fx::ZERO);
    /// (0, 1).
    pub const Y: Vec2Fx = Vec2Fx::new(Fx::ZERO, Fx::ONE);

    /// Construct from components.
    #[inline]
    pub const fn new(x: Fx, y: Fx) -> Vec2Fx {
        Vec2Fx { x, y }
    }

    /// Construct from integer components.
    #[inline]
    pub const fn from_ints(x: i32, y: i32) -> Vec2Fx {
        Vec2Fx::new(Fx::from_int(x), Fx::from_int(y))
    }

    /// Unit vector at `angle` radians from +x (towards +y).
    #[inline]
    pub fn from_angle(angle: Fx) -> Vec2Fx {
        let (s, c) = angle.sin_cos();
        Vec2Fx::new(c, s)
    }

    /// Dot product (saturating).
    #[inline]
    pub fn dot(self, o: Vec2Fx) -> Fx {
        self.x * o.x + self.y * o.y
    }

    /// 2D cross product / perp-dot `self.x * o.y - self.y * o.x` (saturating).
    #[inline]
    pub fn cross(self, o: Vec2Fx) -> Fx {
        self.x * o.y - self.y * o.x
    }

    /// Perpendicular vector `(-y, x)` (rotated +90°).
    #[inline]
    pub fn perp(self) -> Vec2Fx {
        Vec2Fx::new(-self.y, self.x)
    }

    /// Squared length (saturating).
    #[inline]
    pub fn length_squared(self) -> Fx {
        self.dot(self)
    }

    /// Exact length, `floor(|v| · 2³²) / 2³²`. Never saturates: computed as a 128-bit integer
    /// square root of `x² + y²`.
    #[inline]
    pub fn length(self) -> Fx {
        let x = self.x.raw().unsigned_abs() as u128;
        let y = self.y.raw().unsigned_abs() as u128;
        // Each square < 2^126, so the sum fits in u128. Result is Q32 directly.
        let r = isqrt_u128(x * x + y * y);
        // |v| <= sqrt(2) * 2^63 can exceed i64::MAX only for near-MIN components.
        if r > i64::MAX as u128 {
            Fx::MAX
        } else {
            Fx::from_raw(r as i64)
        }
    }

    /// Distance to `o`.
    #[inline]
    pub fn distance(self, o: Vec2Fx) -> Fx {
        (o - self).length()
    }

    /// Unit vector in the same direction; zero stays zero.
    #[inline]
    pub fn normalize_or_zero(self) -> Vec2Fx {
        let len = self.length();
        if len.is_zero() {
            Vec2Fx::ZERO
        } else {
            Vec2Fx::new(self.x / len, self.y / len)
        }
    }

    /// Angle from +x in radians, `(-π, π]`.
    #[inline]
    pub fn angle(self) -> Fx {
        Fx::atan2(self.y, self.x)
    }

    /// Rotate by `angle` radians.
    #[inline]
    pub fn rotate(self, angle: Fx) -> Vec2Fx {
        let (s, c) = angle.sin_cos();
        Vec2Fx::new(self.x * c - self.y * s, self.x * s + self.y * c)
    }

    /// Linear interpolation.
    #[inline]
    pub fn lerp(self, to: Vec2Fx, t: Fx) -> Vec2Fx {
        Vec2Fx::new(self.x.lerp(to.x, t), self.y.lerp(to.y, t))
    }

    /// Component-wise absolute value.
    #[inline]
    pub fn abs(self) -> Vec2Fx {
        Vec2Fx::new(self.x.abs(), self.y.abs())
    }
}

impl core::fmt::Debug for Vec2Fx {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Vec2Fx({:.6}, {:.6})", self.x, self.y)
    }
}

macro_rules! vec_binop {
    ($tr:ident $m:ident $atr:ident $am:ident $op:tt) => {
        impl $tr for Vec2Fx {
            type Output = Vec2Fx;
            #[inline]
            fn $m(self, o: Vec2Fx) -> Vec2Fx { Vec2Fx::new(self.x $op o.x, self.y $op o.y) }
        }
        impl $atr for Vec2Fx {
            #[inline]
            fn $am(&mut self, o: Vec2Fx) { *self = *self $op o; }
        }
    };
}
vec_binop!(Add add AddAssign add_assign +);
vec_binop!(Sub sub SubAssign sub_assign -);

macro_rules! vec_scalar {
    ($tr:ident $m:ident $atr:ident $am:ident $op:tt $rhs:ty) => {
        impl $tr<$rhs> for Vec2Fx {
            type Output = Vec2Fx;
            #[inline]
            fn $m(self, s: $rhs) -> Vec2Fx { Vec2Fx::new(self.x $op s, self.y $op s) }
        }
        impl $atr<$rhs> for Vec2Fx {
            #[inline]
            fn $am(&mut self, s: $rhs) { *self = *self $op s; }
        }
    };
}
vec_scalar!(Mul mul MulAssign mul_assign * Fx);
vec_scalar!(Div div DivAssign div_assign / Fx);
vec_scalar!(Mul mul MulAssign mul_assign * i32);
vec_scalar!(Div div DivAssign div_assign / i32);

impl Mul<Vec2Fx> for Fx {
    type Output = Vec2Fx;
    #[inline]
    fn mul(self, v: Vec2Fx) -> Vec2Fx {
        v * self
    }
}

impl Neg for Vec2Fx {
    type Output = Vec2Fx;
    #[inline]
    fn neg(self) -> Vec2Fx {
        Vec2Fx::new(-self.x, -self.y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn basics() {
        let a = Vec2Fx::from_ints(3, 4);
        assert_eq!(a.length(), Fx::from_int(5));
        assert_eq!(a.length_squared(), Fx::from_int(25));
        assert_eq!(a.dot(Vec2Fx::from_ints(2, -1)), Fx::from_int(2));
        assert_eq!(a.cross(Vec2Fx::X), Fx::from_int(-4));
        assert_eq!(a.perp(), Vec2Fx::from_ints(-4, 3));
        assert_eq!(Vec2Fx::ZERO.normalize_or_zero(), Vec2Fx::ZERO);
        assert_eq!(Vec2Fx::new(Fx::MAX, Fx::MAX).length(), Fx::MAX);
    }

    #[test]
    fn rotation() {
        let r = Vec2Fx::X.rotate(Fx::FRAC_PI_2);
        assert!(r.x.abs().raw() < 16 && (r.y - Fx::ONE).abs().raw() < 16);
        let v = Vec2Fx::from_angle(Fx::from_ratio(7, 10));
        assert!((v.angle() - Fx::from_ratio(7, 10)).abs().raw() < 200);
    }

    proptest! {
        #[test]
        fn length_exact(x in -(1i64 << 50)..(1i64 << 50), y in -(1i64 << 50)..(1i64 << 50)) {
            let l = Vec2Fx::new(Fx::from_raw(x), Fx::from_raw(y)).length().raw() as i128;
            let n = x as i128 * x as i128 + y as i128 * y as i128;
            prop_assert!(l * l <= n && (l + 1) * (l + 1) > n);
        }

        #[test]
        fn normalized_is_unit(x in -(1i64 << 50)..(1i64 << 50), y in -(1i64 << 50)..(1i64 << 50)) {
            prop_assume!(x != 0 || y != 0);
            prop_assume!(x.unsigned_abs().max(y.unsigned_abs()) > 1 << 20);
            let n = Vec2Fx::new(Fx::from_raw(x), Fx::from_raw(y)).normalize_or_zero();
            prop_assert!((n.length() - Fx::ONE).abs().raw() < 1 << 14);
        }
    }
}
