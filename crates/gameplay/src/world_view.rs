//! Synchronous world facts needed by local gameplay decisions.

/// Read-only authoritative facts without exposing chunk publication or transport.
pub trait GameplayWorld {
    /// Resolves the retained identity and properties of one item stack.
    fn canonical_item_stack(
        &self,
        stack: &protocol::NetworkItemStack,
    ) -> Option<client_world::CanonicalItemStack>;
    /// Borrows an actor by its persistent identity.
    fn actor_by_unique_id(&self, unique_id: i64) -> Option<&client_world::ActorSnapshot>;
    /// Borrows an actor by its session runtime identity.
    fn actor(&self, runtime_id: u64) -> Option<&client_world::ActorSnapshot>;
    /// Reads the local actor's runtime identity.
    fn local_player_runtime_id(&self) -> u64;
    /// Reads the local actor's persistent identity.
    fn local_player_unique_id(&self) -> i64;
    /// Reads the local player's resolved mount seat.
    fn local_rider_seat_pose(&self) -> Option<([f32; 3], f32)>;
    /// The local player's seat feet for each physics tick of the coming frame.
    fn local_rider_seats(&self) -> Option<client_world::RiderSeats> {
        None
    }
    /// The seat feet the local player gets off its mount from.
    fn local_rider_exit_seat(&self) -> Option<[f32; 3]> {
        None
    }
    /// The vehicle the local player steers from its controlling seat; worlds without
    /// riding links steer none.
    fn local_controlled_vehicle(&self) -> Option<&client_world::ActorSnapshot> {
        None
    }
    /// The local player's seat feet and body yaw if its vehicle's feet were at
    /// `vehicle_feet`, facing `vehicle_yaw`.
    fn local_rider_seat_on(
        &self,
        _vehicle_feet: [f32; 3],
        _vehicle_yaw: f32,
    ) -> Option<([f32; 3], f32)> {
        None
    }
    /// Counts server changes to the vehicle the local player steers, which prediction follows.
    fn local_vehicle_revision(&self) -> client_world::VehicleRevision {
        client_world::VehicleRevision::default()
    }
    /// Whether the local player got off its mount on the client while the server's link for
    /// it still stands; it then rides nothing until the server's links for it change.
    fn local_player_left_mount(&self) -> bool {
        false
    }
    /// Whether the current vehicle selects the local player as its controller.
    fn local_vehicle_controlled(&self) -> bool {
        false
    }
    /// Whether the local player may sprint on its mount.
    fn local_rider_can_sprint(&self) -> bool {
        false
    }
    /// Whether the local player gets off its mount by jumping.
    fn local_jump_leaves_mount(&self) -> bool {
        false
    }
    /// Reads the network palette's ID encoding mode.
    fn network_id_mode(&self) -> assets::NetworkIdMode;
    /// Resolves one network block ID into the store's palette identity.
    fn resolve_block_network_id(&self, network_id: u32) -> u32;
    /// Reads the store's air identity.
    fn air_block_id(&self) -> u32;
}

impl GameplayWorld for client_world::WorldAuthority {
    fn canonical_item_stack(
        &self,
        stack: &protocol::NetworkItemStack,
    ) -> Option<client_world::CanonicalItemStack> {
        self.canonical_item_stack(stack)
    }
    fn actor_by_unique_id(&self, unique_id: i64) -> Option<&client_world::ActorSnapshot> {
        self.actor_by_unique_id(unique_id)
    }
    fn actor(&self, runtime_id: u64) -> Option<&client_world::ActorSnapshot> {
        self.actor(runtime_id)
    }
    fn local_player_runtime_id(&self) -> u64 {
        self.local_player_runtime_id()
    }
    fn local_player_unique_id(&self) -> i64 {
        self.local_player_unique_id()
    }
    fn local_rider_seat_pose(&self) -> Option<([f32; 3], f32)> {
        self.local_rider_seat_pose()
    }
    fn local_rider_seats(&self) -> Option<client_world::RiderSeats> {
        self.local_rider_seats()
    }
    fn local_rider_exit_seat(&self) -> Option<[f32; 3]> {
        self.local_rider_exit_seat()
    }
    fn local_controlled_vehicle(&self) -> Option<&client_world::ActorSnapshot> {
        self.local_controlled_vehicle()
    }
    fn local_rider_seat_on(
        &self,
        vehicle_feet: [f32; 3],
        vehicle_yaw: f32,
    ) -> Option<([f32; 3], f32)> {
        self.local_rider_seat_on(vehicle_feet, vehicle_yaw)
    }
    fn local_vehicle_revision(&self) -> client_world::VehicleRevision {
        self.local_vehicle_revision()
    }
    fn local_player_left_mount(&self) -> bool {
        self.local_player_left_mount()
    }
    fn local_vehicle_controlled(&self) -> bool {
        self.local_vehicle_controlled()
    }
    fn local_rider_can_sprint(&self) -> bool {
        self.local_rider_can_sprint()
    }
    fn local_jump_leaves_mount(&self) -> bool {
        self.local_jump_leaves_mount()
    }
    fn network_id_mode(&self) -> assets::NetworkIdMode {
        self.network_id_mode()
    }
    fn resolve_block_network_id(&self, network_id: u32) -> u32 {
        world::BlockIds::resolve(&self.decode_ids(self.current_dimension()), network_id)
    }
    fn air_block_id(&self) -> u32 {
        self.air_block_id()
    }
}
