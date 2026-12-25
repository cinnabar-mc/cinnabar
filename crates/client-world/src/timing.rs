//! Keeps smoothed render state out of the actor picks a server can check.

/// Actor state at its completed simulation pose, the only timing server-visible picks accept.
///
/// Only this crate can construct one, so other crates cannot relabel a render pose:
///
/// ```compile_fail
/// let _ = client_world::Observed::new([0.0_f32; 3]);
/// ```
///
/// ```compile_fail
/// use client_world::{Observed, Presented};
/// fn relabel(feet: Presented<[f32; 3]>) -> Observed<[f32; 3]> {
///     feet.into()
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Observed<T>(T);

impl<T> Observed<T> {
    /// Marks state read at a completed actor step.
    pub(crate) const fn new(value: T) -> Self {
        Self(value)
    }

    /// Unwraps the state; the result can no longer reach a server-visible pick.
    pub fn into_inner(self) -> T {
        self.0
    }
}

/// Observed collections yield observed items, so buffering them keeps the marker.
impl<I: Iterator> Iterator for Observed<I> {
    type Item = Observed<I::Item>;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(Observed)
    }
}

/// Actor state smoothed between ticks for drawing, which the server never sees.
///
/// Anyone may mark a value presented; nothing turns it into [`Observed`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Presented<T>(T);

impl<T> Presented<T> {
    /// Marks state derived from a render pose.
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    /// Unwraps the state for drawing and other client-only work.
    pub fn into_inner(self) -> T {
        self.0
    }
}

/// Presented collections yield presented items.
impl<I: Iterator> Iterator for Presented<I> {
    type Item = Presented<I::Item>;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(Presented)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ops::Deref;

    /// Several impls apply once a type gains a listed conversion, which makes `holds` ambiguous.
    trait Unconvertible<Marker> {
        fn holds() {}
    }
    impl<T> Unconvertible<()> for T {}
    impl<T: Into<Observed<f32>>> Unconvertible<u8> for T {}
    impl<T: Deref> Unconvertible<u16> for T {}

    /// Compiling is the check: neither a presented nor a bare value converts into an observed one.
    #[test]
    fn nothing_converts_into_observed_state() {
        <Presented<f32> as Unconvertible<_>>::holds();
        <f32 as Unconvertible<_>>::holds();
    }

    #[test]
    fn markers_keep_iterator_order_and_values() {
        let values = [3, 1, 2];
        let observed = Observed::new(values.into_iter()).map(Observed::into_inner);
        let presented = Presented::new(values.into_iter()).map(Presented::into_inner);
        assert!(observed.eq(values));
        assert!(presented.eq(values));
    }

    #[test]
    fn markers_add_no_storage() {
        assert_eq!(size_of::<Observed<[f32; 3]>>(), size_of::<[f32; 3]>());
        assert_eq!(size_of::<Presented<[f32; 3]>>(), size_of::<[f32; 3]>());
    }
}
