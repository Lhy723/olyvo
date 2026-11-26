// Explicit imports only: parent module glob-imports `gpui_kit::*`, which
// brings in GPUI's `test` macro and would shadow standard `#[test]`.
use super::{
    CROSS_CONFIG_REASON, SAME_LOCATION_REASON, Step, initial_copy_step, is_destination_compatible,
};
use olyvo_domain::CloudPath;

#[test]
fn destination_compatibility_blocks_cross_config_pairs() {
    let imported_source = CloudPath::parse("gdrive:docs").expect("valid imported path");
    let app_owned_dest = CloudPath::parse("app/nas:backup").expect("valid app-owned path");
    let imported_dest = CloudPath::parse("onedrive:archive").expect("valid imported path");

    assert_eq!(
        is_destination_compatible(&imported_source, &app_owned_dest),
        Err(CROSS_CONFIG_REASON)
    );
    assert_eq!(
        is_destination_compatible(&app_owned_dest, &imported_source),
        Err(CROSS_CONFIG_REASON)
    );
    assert_eq!(
        is_destination_compatible(&imported_source, &imported_source),
        Err(SAME_LOCATION_REASON)
    );
    assert_eq!(
        is_destination_compatible(&imported_source, &imported_dest),
        Ok(())
    );
}

#[test]
fn two_pane_trigger_prefills_opposite_pane_and_starts_in_plan_step() {
    let source = CloudPath::parse("gdrive:design").expect("valid source");
    let opposite_compatible = CloudPath::parse("onedrive:backup").expect("valid destination");
    let opposite_cross_config =
        CloudPath::parse("app/nas:backup").expect("valid app-owned destination");

    assert_eq!(
        initial_copy_step(&source, Some(&opposite_compatible)),
        Step::PlanAndApprove
    );
    // If the opposite pane is in a different config scope or identical to source,
    // fallback safely to Step::PickDestination instead of running an invalid plan.
    assert_eq!(
        initial_copy_step(&source, Some(&opposite_cross_config)),
        Step::PickDestination
    );
    assert_eq!(
        initial_copy_step(&source, Some(&source)),
        Step::PickDestination
    );
}

#[test]
fn single_pane_trigger_without_prefill_starts_in_pick_destination_step() {
    let source = CloudPath::parse("app/nas:photos").expect("valid app-owned source");
    assert_eq!(initial_copy_step(&source, None), Step::PickDestination);
}
