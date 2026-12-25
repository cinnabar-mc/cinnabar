use super::*;
use block_overlay::test_support::carriers::multi_page;

#[test]
fn multi_page_session_reloads_restores_and_rejects_overflow_without_losing_base() {
    let (base, compiled) = multi_page();
    let compiled = Arc::new(compiled);
    let ids = 1..3;
    let install = |compiled| {
        client_packs::resource_packs::session_runtime_assets(&base, Some(&ids), compiled)
    };
    let first = install(Some(&compiled));
    assert!(!Arc::ptr_eq(&first, &base));
    let mut changed = (*compiled).clone();
    let page = &mut changed.overlay.textures[0];
    for mip in &mut page.mips {
        mip.rgba8 = [12, 34, 56, 255].repeat(mip.rgba8.len() / 4).into();
    }
    let changed_overlay = Arc::new(changed.clone());
    let reloaded = install(Some(&changed_overlay));
    assert!(!Arc::ptr_eq(&first, &reloaded));
    assert_eq!(
        &reloaded.texture_pages()[2].texture.mips[0].rgba8[..4],
        &[12, 34, 56, 255]
    );
    assert!(Arc::ptr_eq(&install(None), &base));
    changed.overlay.textures.resize(
        assets::MAX_TEXTURE_PAGES - base.texture_pages().len() + 1,
        changed.overlay.textures[0].clone(),
    );
    assert!(Arc::ptr_eq(&install(Some(&Arc::new(changed))), &base));
}
