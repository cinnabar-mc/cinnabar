//! Bedrock packets encoded with the generated wire contract.

mod actor;
mod audio;
mod blob_cache;
mod block_edit;
mod boss;
mod camera;
pub mod capture;
mod codec;
mod credits;
mod dimension;
mod disconnect;
mod emote;
mod experience;
pub mod identity;
mod interaction;
mod inventory;
mod item;
mod item_capacity;
mod login;
mod movement;
mod nbt_tree;
mod packet;
mod packet_relay;
pub mod packet_tap;
pub use packet_relay::{PacketRelay, RELAY_TICK, RelayOutput, RelayPack};
mod particle;
mod permissions;
mod primitive_shapes;
mod raw_packet;
mod raw_text;
mod respawn;
mod server_policy;
mod settings;
mod skin_change;
pub use skin_change::{
    builtin_skin_id, cape_content_id, custom_skin_id, player_skin_packet,
    set_skin_packet_engine_version, set_skin_packet_uuid,
};
mod session_transport;
pub mod session_wire;
mod transfer;
mod translation_parameter;
mod ui;
mod world;
pub use experience::{
    EXPERIENCE_CHANNEL, ExperienceMessage, MAX_EXPERIENCE_CONTROL_BYTES,
    MAX_EXPERIENCE_ENVELOPE_BYTES, experience_packet, experience_world_ack, is_experience_packet,
};

pub use actor::{
    ACTOR_DATA_ID_FLAGS_THIRD, ActorAttribute, ActorAttributeModifier, ActorAttributesUpdateEvent,
    ActorEffectAction, ActorEffectEvent, ActorEvent, ActorIdentifier, ActorIdentifierRegistry,
    ActorInterpolation, ActorKind, ActorLinkEvent, ActorLinkType, ActorMetadata,
    ActorMetadataUpdateEvent, ActorMetadataValue, ActorMoveEvent, ActorPacketError,
    ActorPositionOrigin, ActorProperty, ActorRemoveEvent, ActorSpawnEvent, ActorStatusEvent,
    ActorStatusKind, ActorTakeItemEvent, HASTE_EFFECT_ID, ITEM_ACTOR_NETWORK_OFFSET,
    MAX_ACTOR_ATTRIBUTE_MODIFIERS, MAX_ACTOR_ATTRIBUTES, MAX_ACTOR_IDENTIFIER_BYTES,
    MAX_ACTOR_IDENTIFIERS, MAX_ACTOR_LINKS_PER_SPAWN, MAX_ACTOR_METADATA_ENTRIES,
    MAX_ACTOR_METADATA_NBT_BYTES, MAX_ACTOR_METADATA_STRING_BYTES, MAX_ACTOR_NAME_BYTES,
    MAX_ACTOR_PROPERTIES, MAX_PLAYER_LIST_RECORDS, MAX_PLAYER_LIST_SKIN_BYTES,
    MINING_FATIGUE_EFFECT_ID, PaintingData, PaintingDirection, PlayerListEntry,
    PlayerListUpdateEvent, PlayerSkin, PlayerSkinUnavailable, normalize_classic_skin_rgba8,
    normalize_custom_skin_rgba8,
};
pub use audio::{
    AudioEvent, LevelAudioEvent, LevelEventSound, MAX_AUDIO_IDENTIFIER_BYTES, PlayAudioEvent,
    StopAudioEvent,
};
pub use blob_cache::{
    BlobCacheError, BlobCacheLimits, BlobCacheReady, BlobCacheResolver, BlobCacheStats,
    BlobCacheStatus, BlobCacheStore, CLIENT_BLOB_CACHE_TRIM_FLOOR_BYTES,
    CLIENT_BLOB_CACHE_TRIM_TRIGGER_BYTES, ClientBlobCache, MAX_CLIENT_BLOB_CACHE_ENTRIES,
    MAX_CLIENT_BLOB_HASHES_PER_PACKET, MAX_CLIENT_BLOB_ORDINARY_READY_BYTES,
    MAX_CLIENT_BLOB_ORDINARY_READY_EVENTS, MAX_CLIENT_BLOB_PENDING_BYTES,
    MAX_CLIENT_BLOB_PENDING_TRANSACTIONS, MAX_CLIENT_BLOB_READY_BYTES,
    MAX_CLIENT_BLOB_RECONSTRUCTED_BYTES, MAX_CLIENT_BLOB_RECOVERY_READY_EVENTS,
    MAX_CLIENT_BLOB_STAGED_BYTES_PER_TRANSACTION, WeakClientBlobCache, client_blob_hash,
};
pub use block_edit::{
    CommandBlockFields, command_block_update_packet, map_info_request_packet, sign_edit_packet,
};
pub use boss::boss_registration_response;
pub use camera::{
    CameraAimAssistAction, CameraAimAssistActorPriority, CameraAimAssistCategory,
    CameraAimAssistExclusions, CameraAimAssistItemSetting, CameraAimAssistPreset,
    CameraAimAssistPresetSettings, CameraAimAssistPriorities, CameraAimAssistPriority,
    CameraAimAssistRegistry, CameraAimAssistSettings, CameraAimAssistTargetMode, CameraEase,
    CameraEvent, CameraFadeColor, CameraFadeInstruction, CameraFadeTimes, CameraFovInstruction,
    CameraInstructionEvent, CameraPreset, CameraSetInstruction, CameraShakeAction,
    CameraShakeEvent, CameraShakeType, CameraSpline, CameraSplineInstruction, CameraSplineKind,
    CameraSplineProgressKeyFrame, CameraSplineRotationKeyFrame, CameraSwitchEvent,
    CameraTargetInstruction, ClientInputLock, ClientInputLocks, MAX_CAMERA_AIM_ASSIST_ENTRIES,
    MAX_CAMERA_EASE_IDENTIFIER_BYTES, MAX_CAMERA_PRESETS, MAX_CAMERA_SPLINE_POINTS,
    camera_aim_assist_activation_packet,
};
pub use codec::{
    PacketDecodeError, PacketEncodeError, ProtocolError, SessionError, decode_batch, encode,
};
pub use credits::{ShowCreditsEvent, credits_finished_packet};
pub use dimension::{LoadingScreenPhase, dimension_change_done_packet, loading_screen_packet};
pub use disconnect::ServerDisconnectEvent;
pub use emote::emote_packet;
pub use interaction::{
    ActorUseAction, ActorUsePacketError, ActorUseRequest, ArmorEquipChange, BlockUsePacketError,
    BlockUseRequest, HeldItemRequest, ItemUseHand, ItemUseTrigger, PredictedSlotChange,
    SwingSource, click_air_equip_packet, click_air_packet, click_block_packet,
    click_block_transaction_packet, creative_destroy_block_packet, deny_destroy_block_packet,
    destroy_block_packet, entity_hover_packet, is_actor_attack, is_aim_assist_rotation_action,
    release_item_packet, start_item_use_on_packet, stop_item_use_on_packet, stop_riding_packet,
    stop_sleeping_packet, swing_arm_packet, use_actor_packet, use_item_as_attack_packet,
    writable_book_init_change,
};
pub use inventory::recipes::{
    BrewingItem, BrewingMix, BrewingMixItem, BrewingRecipe, MAX_RECIPE_INGREDIENTS, MultiRecipe,
    RECIPE_ANY_AUX, RECIPE_OWNED_BYTES, RecipeCatalog, RecipeDefinition, RecipeHandle,
    RecipeIdentity, RecipeIdentityHandle, RecipeIngredient, RecipeIngredientView, RecipeOutput,
    RecipeOutputData, RecipeUnlockOperation, RecipeUnlockState, RecipeUnlockUpdate,
    RecipeUnlockingContext, RecipeUpdate, ScreenIngredient, ScreenRecipe, ScreenRecipeKind,
    ScreenRecipes, decode_recipe_unlocks, decode_recipe_update, empty_recipe_extra,
    recipe_binding_supported, vanilla_tag_contains,
};
pub use inventory::{
    ARMOR_SLOTS, ARMOR_WINDOW_ID, AutoCraftIngredient, BookEdit, CONTAINER_NAME_CREATED_OUTPUT,
    CONTAINER_NAME_HOTBAR, CRAFTING_INPUT_SLOTS, CREATED_OUTPUT_SLOT, ContainerWindow, CraftResult,
    LAST_CONTAINER_NAME, LEGACY_TRADE_SLOTS, MAX_BOOK_PAGE_BYTES, MAX_STACK_REQUEST_ACTIONS,
    MAX_STACK_REQUEST_AMOUNT, MODERN_TRADE_SLOTS, NO_CONTAINER_WINDOW_TYPE, StackItemDescriptor,
    TradeEvent, TradeItem, TradeOffer, TrimRegistry, WINDOW_TYPE_TRADE, actor_pick_request_packet,
    block_pick_request_packet, book_edit_packet, container_window, crafter_slot_toggle_packet,
    is_personal_ui_inventory, lectern_update_packet,
};
pub use inventory::{
    ArmorDamage, ArmorDamageEvent, CONTAINER_NAME_ARMOR,
    CONTAINER_NAME_COMBINED_HOTBAR_AND_INVENTORY, CONTAINER_NAME_CRAFT_INPUT,
    CONTAINER_NAME_CURSOR, CONTAINER_NAME_DYNAMIC, CONTAINER_NAME_INVENTORY,
    CONTAINER_NAME_LEVEL_ENTITY, CONTAINER_NAME_OFFHAND, CONTAINER_NAME_VIRTUAL_CONTAINER,
    CanonicalCell, ContainerCloseEvent, ContainerDataEvent, ContainerIdentity, ContainerOpenEvent,
    CraftingRules, CreativeCategory, CreativeContentEvent, CreativeGroup, CreativeItem,
    DYNAMIC_STORAGE_WINDOW_ID, FurnaceKind, FurnaceLayout, FurnaceOptions, FurnaceOptionsEvent,
    FurnaceTab, InventoryAuthority, InventoryContentEvent, InventoryEvent, InventoryPacketError,
    InventorySlotEvent, InventoryTransactionEvent, ItemStackResponseEvent, MAX_CONTAINER_SLOTS,
    MAX_CREATIVE_GROUPS, MAX_CREATIVE_ITEMS, MAX_FILTER_STRINGS, MAX_ITEM_NBT_BYTES,
    MAX_RESPONSE_CONTAINERS, MAX_RESPONSE_NAME_BYTES, MAX_STACK_RESPONSES,
    MAX_VIRTUAL_CONTAINER_SLOTS, NormalInventoryChange, NormalInventorySource, OFFHAND_WINDOW_ID,
    PLAYER_INVENTORY_SLOTS, PLAYER_INVENTORY_WINDOW_ID, SelectedSlotEvent, SlotIdentity,
    StackRequestAction, StackRequestContainer, StackRequestSlot, StackResponse,
    StackResponseContainer, StackResponseSlot, StackResponseStatus, UI_INVENTORY_WINDOW_ID,
    VerifiedNetworkItemStack, VirtualContainerCloseCause, VirtualContainerCloseEvent,
    VirtualContainerCloseKind, VirtualContainerOpenEvent, WINDOW_TYPE_VIRTUAL_CONTAINER,
    container_close_packet, furnace_options_packet, inventory_drop_transaction_packet,
    is_legacy_request_id, item_stack_request_batch, item_stack_request_packet,
    item_stack_request_packet_filtered, next_legacy_request_id,
    normal_inventory_transaction_packet, normalize_authority, open_inventory_packet,
    personal_craft_content_indices, personal_craft_slot_index, project_container_cell,
    repeated_container_open_warning_packet, validate_item_nbt_size, virtual_container_close_packet,
};
pub use inventory::{
    EnchantOption, EnchantOptionsEvent, IngredientObservation, InventoryLayout, InventoryOptions,
    InventoryRightTab, InventoryTab, MAX_ENCHANT_OPTIONS, MAX_GENERIC_STORAGE_SLOTS,
    MAX_RECIPE_OBSERVATIONS, MineBlockRequest, MineBlockRequestError, OpenCells, RecipeObservation,
    RecipeObservations, RecipeRegistryError, RecipeRegistrySnapshot, UI_SLOT_COUNT,
    WINDOW_TYPE_ANVIL, WINDOW_TYPE_BEACON, WINDOW_TYPE_BLAST_FURNACE, WINDOW_TYPE_BREWING_STAND,
    WINDOW_TYPE_CARTOGRAPHY, WINDOW_TYPE_COMMAND_BLOCK, WINDOW_TYPE_CONTAINER, WINDOW_TYPE_CRAFTER,
    WINDOW_TYPE_DISPENSER, WINDOW_TYPE_DROPPER, WINDOW_TYPE_ENCHANTMENT, WINDOW_TYPE_FURNACE,
    WINDOW_TYPE_GRINDSTONE, WINDOW_TYPE_HOPPER, WINDOW_TYPE_HORSE, WINDOW_TYPE_LECTERN,
    WINDOW_TYPE_LOOM, WINDOW_TYPE_SMITHING_TABLE, WINDOW_TYPE_SMOKER, WINDOW_TYPE_STONECUTTER,
    WINDOW_TYPE_WORKBENCH, WindowKind, WindowSegment, inventory_options_packet, is_chest_like_name,
    is_open_window_name, is_result_preview_name, open_cell_request, open_name_first_cell,
    ui_slot_container_name, ui_slot_for_name, ui_slot_request_container,
};
pub use item::{
    ActorActionEvent, ActorActionKind, ActorHandedness, ArmorEquipmentEvent, ContainedItem,
    ContainedItems, CustomArmorTrim, DiggerBlock, DiggerSpeed, DiggerStates, EquipmentEvent,
    FireworkExplosion, FoodProperties, HOTBAR_SLOT_COUNT, ItemActorEvent, ItemAnvilData,
    ItemAttackCooldown, ItemAttackTiming, ItemBlockList, ItemBook, ItemComponents,
    ItemCooldownEvent, ItemDigger, ItemDisplay, ItemFireworks, ItemNbtEdit, ItemPacketError,
    ItemRegistryEntry, ItemRegistryEvent, ItemRegistryVersion, ItemSeed, ItemShooter,
    ItemStackFacts, ItemStackFactsCache, ItemUseCooldown, KineticWeaponTiming,
    MAX_ACTION_IDENTIFIER_BYTES, MAX_ANIMATE_ENTITY_IDS, MAX_ANIMATION_IDENTIFIER_BYTES,
    MAX_BOOK_PAGES, MAX_ITEM_EXTRA_BYTES, MAX_ITEM_REGISTRY_ENTRIES, NetworkItemStack,
    TRIMMABLE_ARMORS_TAG, apply_banner_to_shield, apply_item_trim, book_init_extra,
    book_needs_init, cooldown_category, edit_item_extra, held_items_match, item_anvil_data,
    item_banner_patterns, item_banner_type, item_block_list, item_book, item_bundle_id,
    item_charged_projectile, item_custom_color, item_custom_name, item_display,
    item_enchantment_level, item_enchantment_level_value, item_enchantment_mask, item_extra_damage,
    item_extra_damage_integer, item_extra_damage_value, item_extra_lock, item_extra_slot_locked,
    item_extra_unbreakable, item_filtered_custom_name, item_firework_star, item_fireworks,
    item_has_enchantment_list, item_has_trim, item_id_aux, item_map_id, item_repair_cost,
    item_shield_pattern, item_stack_damage, item_trim, item_use_progress_packet,
    item_user_data_equal, map_id_from_decimal, offhand_equipment_packet, select_hotbar_slot_packet,
    vanilla_item_registry,
};
pub use item_capacity::{ITEM_DEFAULT_MAX_STACK_SIZE, vanilla_item_capacity};
pub use respawn::{respawn_ready_packet, respawn_request_packet};
pub use server_policy::{ServerPolicy, is_server_policy_id};

pub use login::{
    BaseGameVersion, ClientCape, ClientRandomId, ClientSkin, ClientSkinGeometry, GAME_VERSION,
    GameData, JoinPreparation, LoginSequence, LoginSettings, PROTOCOL_VERSION,
    PacketIdTraceSnapshot, PlayOutbound, PlaySession, ResourcePackArchive, ResourcePackContentKey,
    ResourcePackHandoff, SessionIo, SessionLogin, StartupItems, StartupSettings,
    WRITE_FAILURE_DRAIN, WebSessionReader, login_memory_tier, network_stack_latency_reply,
};
pub use movement::{
    BlockAction, BlockActionKind, BlockActions, BlockItemInteraction, InteractionEncodeError,
    MovementPredictionSync, PlayerAuthInputError, PlayerAuthInputInteractions,
    PlayerAuthInputSnapshot, PlayerAuthInputTraceSample, PlayerInputFlags, PlayerInputMode,
    PlayerInteractionModel, PredictedVehicleInput, client_movement_prediction_sync,
    player_auth_input, player_auth_input_trace_sample, player_auth_input_with_interactions,
    player_auth_input_with_mining_request,
};
pub use packet::{Packet, PacketKind};
pub use particle::{
    LevelParticleEvent, MAX_PARTICLE_NAME_BYTES, MAX_PARTICLE_VARIABLES_BYTES, ParticleEvent,
    SpawnParticleEffectEvent,
};
pub use permissions::{
    AbilitiesUpdate, AbilityLayerEvidence, AbilityLayersEvidence, MAX_ABILITY_LAYERS,
    decode_abilities_update,
};
pub use raw_text::{
    FormTextBudget, MAX_FORM_TEXT_EXPANSION_BYTES, MAX_RAW_TEXT_COMPONENTS, MAX_RAW_TEXT_DEPTH,
    MAX_RAW_TEXT_EXPANSION_BYTES, MAX_RAW_TEXT_INPUT_BYTES, MAX_RAW_TEXT_NODES,
    MAX_RAW_TEXT_OUTPUT_BYTES, RawTextComponent, RawTextDocument, RawTextResolution,
    RawTextResolver, ResolvedRawText, format_translation, format_translation_chars, parse_raw_text,
};
pub use render_api::primitive_shapes::{
    PrimitiveShapeChange, PrimitiveShapeData, PrimitiveShapeKind, PrimitiveShapeUpdate,
    PrimitiveShapesEvent, PrimitiveText,
};
#[cfg(not(target_arch = "wasm32"))]
pub use session_transport::report_pack_application;
pub use settings::request_chunk_radius_packet;
pub use transfer::{MAX_TRANSFER_HOST_BYTES, ServerTransferEvent, ServerTransferRejection};
pub use translation_parameter::localize_parameter_prefix;
pub use ui::{
    ALL_PLAYERS_MENTION, BlockCrackAction, BlockCrackEvent, BossAction, BossColor, BossEvent,
    BossOverlay, BossStyle, ChatAutocompleteAction, ChatAutocompleteCatalog,
    ChatAutocompleteCatalogError, ChatAutocompleteCompletion, ChatAutocompleteEvent,
    ChatPacketError, CommandOutputEvent, CommandOutputMessage, CommandParam, CommandParamKind,
    CommandSpec, CommandTreeEvent, CompletionContext, CustomForm, CustomFormElement,
    CustomFormValue, DeathInfoEvent, DeathRules, ElementMenuForm, FormButtonImage, FormControlLock,
    FormKind, FormNumber, FormRequestEvent, FormText, GameModeEvent, GameModeUpdate, HudEvent,
    HudRules, LocatorEvent, LocatorWaypointUpdate, MAX_BOSS_EVENTS, MAX_CHAT_AUTOCOMPLETE,
    MAX_CHAT_AUTOCOMPLETE_BYTES, MAX_CHAT_PARAMETERS, MAX_COMMAND_OUTPUT_MESSAGES,
    MAX_CUSTOM_FORM_ITEMS, MAX_FORM_JSON_BYTES, MAX_OUTBOUND_CHAT_BYTES,
    MAX_SCORE_ENTRIES_PER_PACKET, MAX_UI_TEXT_BYTES, MenuElement, ModalDialogForm,
    ModalFormResponseSelection, NPC_DIALOGUE_FORM_ID, NpcActorDialogue, NpcButton, NpcDialogueForm,
    NpcRequestKind, ObjectiveEvent, PlayerStatus, RawTextEvent, ScoreAction, ScoreEntry,
    ScoreEvent, ScoreIdentity, ServerFormModel, SleepStatusEvent, TextCategory, TextEvent,
    TextKind, TextMenuForm, TitleAction, TitleEvent, UiEvent, UiPacketError, UnsupportedForm,
    chat_input_packet, chat_text_packet, command_request_packet, custom_form_submit_response, ddui,
    modal_form_busy_response, modal_form_cancel_response, modal_form_submit_response,
    npc_request_packet, quote_chat_player_name, server_settings_request_packet, slider_grid_value,
};
pub use world::{
    ActorBlockSyncMessage, ActorMotionEvent, ActorPropertySyncEvent, BiomeDefinitionEvent,
    BiomeDefinitionsEvent, BlockEntityUpdateEvent, BlockEventEvent, BlockUpdateEvent,
    CLASSIC_OVERWORLD_RANGE, ChangeDimensionEvent, ChunkResyncEvent, CustomBlock,
    CustomBlockMining, CustomBlockPhysics, CustomBlockVisuals, CustomBlocks, CustomBox,
    CustomCollision, CustomHashedState, CustomMaterialInstance, CustomMiningItem,
    CustomMiningSpeed, CustomPermutation, CustomPhysicalComponents, CustomPlacement,
    CustomSelection, CustomStateAxis, CustomStateValue, CustomTransformation,
    CustomVisualComponents, DaylightCycleUpdateEvent, DimensionHeightDiagnostic, DimensionRange,
    END_DIMENSION_ID, GameRulesEvent, HeightmapDiagnostic, LEGACY_OVERWORLD_RANGE, LevelChunkEvent,
    LevelChunkMode, MAP_IMAGE_SIDE, MAX_BIOME_DEFINITIONS, MAX_BIOME_NAME_BYTES,
    MAX_DIMENSION_DEFINITIONS, MODERN_OVERWORLD_RANGE, MapDataEvent, MovePlayerEvent,
    MovePlayerMode, MovementCorrectionSubject, MovementEffectEvent, MovementEffectKind,
    NETHER_DIMENSION_ID, OVERWORLD_CLOCK_ID, OVERWORLD_CLOCK_NAME, OVERWORLD_DIMENSION_ID,
    OpenCommandBlockEvent, OpenSignEvent, PLAYER_NETWORK_OFFSET, PlayerGameMode,
    PlayerMovementCorrectionEvent, PublisherUpdateEvent, RespawnEvent, STANDING_PLAYER_EYE_HEIGHT,
    SetTimeEvent, SubChunkBatchEvent, SubChunkDiagnostic, SubChunkEntryEvent,
    SubChunkReplyAdmissionEvent, SubChunkResult, SubChunkUnavailable, SyncedBlockUpdateEvent,
    WeatherChannel, WeatherUpdateEvent, WorldBootstrap, WorldClockDefinition, WorldClockState,
    WorldClockUpdateEvent, WorldEnvironmentBootstrap, WorldEvent, WorldPacketError,
    WorldSpawnEvent, WorldWireError, air_network_id, block_name_sort_key, block_state_network_hash,
    into_world_event, request_sub_chunk_column, request_sub_chunks, vanilla_dimension_range,
};
mod movement_transport;
pub use movement_transport::{BatchSendError, InteractionPacketGuard, PhysicsSendIdentity};

mod fast_transfer_action;
pub use fast_transfer_action::FastTransferAction;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

// Wire suites that inspect packet internals remain unit tests.
#[cfg(test)]
extern crate self as protocol;
#[cfg(test)]
mod tests;

#[cfg(not(target_arch = "wasm32"))]
pub use login::NativeJoinPreparation;
