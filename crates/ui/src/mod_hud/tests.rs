#[cfg(test)]
mod tests {
    use super::*;
    /// A draft holds many independent widgets beyond the legacy sixteen.
    #[test]
    fn huds_accept_many_small_cards() {
        let cards: Vec<_> = (0..24)
            .map(|index| serde_json::json!({"id":format!("module_{index}")}))
            .collect();
        let hud: Hud = serde_json::from_value(serde_json::json!({"cards":cards})).unwrap();
        assert!(hud.validate().is_ok());
    }
    #[test]
    fn larger_card_catalog_keeps_explicit_bounds() {
        let mut hud: Hud = serde_json::from_value(serde_json::json!({"cards":(0..MAX_HUD_CARDS)
            .map(|index|serde_json::json!({"id":format!("card_{index}")})).collect::<Vec<_>>()}))
        .unwrap();
        assert!(hud.validate().is_ok());
        let mut excess = hud.cards[0].clone();
        excess.id = "excess".into();
        hud.cards.push(excess);
        assert!(hud.validate().is_err());
    }
    #[test]
    fn card_defaults_preserve_legacy_background_and_validate_new_presentation_fields() {
        let mut hud: Hud = serde_json::from_str(r#"{"cards":[{"id":"supplies"}]}"#).unwrap();
        assert_eq!(hud.cards[0].position, None);
        assert_eq!(hud.cards[0].background_opacity, 0.82);
        assert_eq!(hud.cards[0].width, DEFAULT_CARD_WIDTH);
        assert!(hud.validate().is_ok());
        for opacity in [0., 0.35, 1.] {
            hud.cards[0].background_opacity = opacity;
            assert!(hud.validate().is_ok());
        }
        for opacity in [f32::NAN, -0.01, 1.01] {
            hud.cards[0].background_opacity = opacity;
            assert!(hud.validate().is_err());
        }
        hud.cards[0].background_opacity = 0.82;
        for position in [[f32::NAN, 0.], [-0.01, 0.], [1.01, 0.], [0., f32::INFINITY]] {
            hud.cards[0].position = Some(position);
            assert!(hud.validate().is_err());
        }
        for position in [[0., 0.], [0.5, 0.5], [1., 1.]] {
            hud.cards[0].position = Some(position);
            assert!(hud.validate().is_ok());
        }
        hud.cards[0].editor_label = "Bad\nlabel".into();
        assert!(hud.validate().is_err());
    }
    #[test]
    fn card_width_is_bounded() {
        let mut hud: Hud = serde_json::from_str(r#"{"cards":[{"id":"fixture"}]}"#).unwrap();
        for width in [1., 64., MAX_CARD_WIDTH] {
            hud.cards[0].width = width;
            assert!(hud.validate().is_ok(), "width={width}");
        }
        for width in [f32::NAN, f32::INFINITY, 0.99, MAX_CARD_WIDTH + 1.] {
            hud.cards[0].width = width;
            assert!(hud.validate().is_err(), "width={width}");
        }
    }
    #[test]
    fn hud_rejects_ambiguous_ids_and_formatted_labels() {
        let card = Card {
            id: "armor".into(),
            editor_label: "Armor".into(),
            anchor: Anchor::TopRight,
            offset: [-6., 6.],
            scale: 1.,
            ..Default::default()
        };
        let mut hud = Hud {
            cards: vec![card],
            ..Default::default()
        };
        assert!(hud.validate().is_ok());
        hud.cards.push(hud.cards[0].clone());
        assert!(hud.validate().is_err());
        hud.cards.pop();
        hud.cards[0].editor_label = "§khidden".into();
        assert!(hud.validate().is_err());
    }
}
use super::*;

/// Native cards and factory resets accept the full published HUD scale range.
#[test]
fn uniform_card_scale_supports_quarter_to_five() {
    for scale in [super::MIN_CARD_SCALE, super::MAX_CARD_SCALE] {
        let hud = super::Hud {
            cards: vec![super::Card {
                id: "clock".into(),
                scale,
                reset_scale: Some(scale),
                ..Default::default()
            }],
            ..Default::default()
        };
        hud.validate().unwrap();
    }
}

/// Background radii default to the original look and reject non-finite or out-of-range values.
#[test]
fn background_radii_default_to_the_original_look_and_are_bounded() {
    let mut hud: super::Hud = serde_json::from_value(serde_json::json!({
        "cards":[{"id":"fps"}]
    }))
    .unwrap();
    assert_eq!(
        hud.cards[0].background_radius,
        super::DEFAULT_CARD_BACKGROUND_RADIUS
    );
    hud.validate().unwrap();
    for radius in [0., 8., super::MAX_CARD_BACKGROUND_RADIUS] {
        hud.cards[0].background_radius = radius;
        hud.validate().unwrap();
    }
    for radius in [
        -0.5,
        super::MAX_CARD_BACKGROUND_RADIUS + 0.5,
        f32::NAN,
        f32::INFINITY,
    ] {
        let mut card = hud.clone();
        card.cards[0].background_radius = radius;
        assert!(card.validate().is_err(), "card radius {radius}");
    }
}

/// Trusted host preview sizes are validated but never cross JSON.
#[test]
fn host_preview_size_is_validated_and_not_serialized() {
    let mut hud = Hud {
        cards: vec![Card {
            id: "touch".into(),
            width: 1.,
            editor_size: Some([2048., 1600.]),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(hud.validate().is_ok());
    let encoded = serde_json::to_value(&hud).unwrap();
    assert!(encoded["cards"][0].get("editor_size").is_none());
    let decoded: Hud = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded.cards[0].editor_size, None);
    for size in [[f32::NAN, 1.], [1., f32::INFINITY], [0., 1.], [-1., 1.]] {
        hud.cards[0].editor_size = Some(size);
        assert!(hud.validate().is_err());
    }
}
