//! Retained container layouts across language and scale changes.

use super::*;
#[test]
fn review_container_layout_remeasures_after_language_or_scale_changes() {
    struct Text(f64);
    impl json_ui::TextMeasure for Text {
        fn extent(&self, _: &str) -> [f64; 2] {
            [self.0, 10.0]
        }
    }
    struct NoTexture;
    impl json_ui::TextureSource for NoTexture {
        /// The measurement fixture has no image sources.
        fn texture(&self, _: &str) -> Option<json_ui::TextureMeta> {
            None
        }
    }
    let mut catalog = json_ui::Catalog::default();
    catalog.apply_pack([("ui/_ui_defs.json", br#"{"ui_defs":["ui/chest.json"]}"#.as_slice()), ("ui/chest.json", br#"{"namespace":"chest","small_chest_screen":{"type":"screen","controls":[{"label":{"type":"label","text":"key","size":["default",10]}}]}}"#.as_slice())]);
    let catalog = Arc::new(catalog);
    let mut cache = None;
    let (context, data, view) = (
        json_ui::Context::desktop(),
        DataSource::new(),
        ViewState::default(),
    );
    for (generation, width) in [(0, 10.0), (1, 30.0)] {
        let text = Text(width);
        let env = json_ui::LayoutEnv {
            text: &text,
            textures: &NoTexture,
        };
        let rendered = ScreenCache::render(
            &mut cache,
            &catalog,
            &catalog,
            "chest.small_chest_screen",
            &context,
            &data,
            &view,
            [100.0; 2],
            &env,
            (1.0, [generation, 0, 0]),
        )
        .unwrap();
        let label = rendered
            .nodes
            .iter()
            .find(|node| node.name == "label")
            .unwrap();
        assert_eq!(label.dest.w, width);
    }
}

#[test]
fn virtual_container_context_selects_exact_row_size_and_grid_capacity() {
    struct FixedText;
    impl json_ui::TextMeasure for FixedText {
        fn extent(&self, _: &str) -> [f64; 2] {
            [40.0, 10.0]
        }
    }
    struct NoTexture;
    impl json_ui::TextureSource for NoTexture {
        fn texture(&self, _: &str) -> Option<json_ui::TextureMeta> {
            None
        }
    }
    let ui_json = br#"{
      "namespace": "virtual_container",
      "cell": { "type": "label", "text": "x", "size": [18, 18] },
      "virtual_container_screen": {
        "type": "screen",
        "variables": [
          { "requires": "$container_rows_1", "$container_root_size": [176, 130] },
          { "requires": "$container_rows_2", "$container_root_size": [176, 148] },
          { "requires": "$container_rows_3", "$container_root_size": [176, 166] },
          { "requires": "$container_rows_4", "$container_root_size": [176, 184] },
          { "requires": "$container_rows_5", "$container_root_size": [176, 202] },
          { "requires": "$container_rows_6", "$container_root_size": [176, 220] }
        ],
        "controls": [
          {
            "root_panel": {
              "type": "panel",
              "size": "$container_root_size",
              "controls": [
                {
                  "root_bg": {
                    "type": "label",
                    "text": "bg",
                    "size": ["100%", "100%"]
                  }
                },
                {
                  "item_grid": {
                    "type": "grid",
                    "grid_rescaling_type": "horizontal",
                    "size": [162, "default"],
                    "maximum_grid_items": "$container_size",
                    "collection_name": "virtual_container_items",
                    "grid_item_template": "virtual_container.cell"
                  }
                }
              ]
            }
          }
        ]
      }
    }"#;
    let mut catalog = json_ui::Catalog::default();
    catalog.apply_pack([
        (
            "ui/_ui_defs.json",
            br#"{"ui_defs":["ui/virtual_container_screen.json"]}"#.as_slice(),
        ),
        ("ui/virtual_container_screen.json", ui_json.as_slice()),
    ]);
    let catalog = Arc::new(catalog);
    let env = json_ui::LayoutEnv {
        text: &FixedText,
        textures: &NoTexture,
    };
    let reference = json_ui::vanilla::Reference::VirtualContainerVirtualContainerScreen.as_str();
    let mut cache = None;
    for (slots, expected_height) in [(5, 130.0), (14, 148.0), (27, 166.0), (54, 220.0)] {
        let context = virtual_container_context(json_ui::Context::desktop(), slots);
        let mut data = DataSource::new();
        data.set_collection(
            json_ui::vanilla::Collection::VirtualContainerItems.as_str(),
            vec![CollectionItem::default(); slots],
        );
        let rendered = ScreenCache::render(
            &mut cache,
            &catalog,
            &catalog,
            reference,
            &context,
            &data,
            &ViewState::default(),
            [400.0, 400.0],
            &env,
            (1.0, [0, 0, 0]),
        )
        .expect("render virtual_container_screen");
        let root_bg = rendered
            .nodes
            .iter()
            .find(|node| node.name == "root_bg")
            .expect("root_bg node");
        assert_eq!(root_bg.dest.w, 176.0);
        assert_eq!(root_bg.dest.h, expected_height, "slots={slots}");
        let grid_cells = rendered
            .nodes
            .iter()
            .filter(|node| node.name == "cell")
            .count();
        assert_eq!(grid_cells, slots, "slots={slots}");
    }
}
