/// Native vanilla Overworld dimension identifier.
pub const OVERWORLD_DIMENSION_ID: i32 = 0;

/// Native vanilla Nether dimension identifier.
pub const NETHER_DIMENSION_ID: i32 = 1;

/// Native vanilla End dimension identifier.
pub const END_DIMENSION_ID: i32 = 2;

/// Vanilla's loading-area anchor when the transfer position lies outside dimension height.
#[must_use]
pub const fn dimension_loading_fallback_y(dimension: i32) -> i32 {
    if dimension == END_DIMENSION_ID { 50 } else { 0 }
}
