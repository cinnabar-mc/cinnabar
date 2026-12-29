(component
  (import "$PLAYER_STATE" (instance $player-state
    (type $i (record (field "identifier" (option string)) (field "network-id" s32)
      (field "metadata" u32) (field "count" u16) (field "block" bool)
      (field "damage" (option u32)) (field "max-durability" (option u32))))
    (export "item" (type $item (eq $i)))
    (type $c (record (field "known" bool) (field "item" (option $item))))
    (export "slot" (type $slot (eq $c)))
    (type $e (record (field "effect-id" u8) (field "ambient" bool)))
    (export "actor-effect" (type $effect (eq $e)))
    (type $g (record (field "main-hand" $slot) (field "offhand" $slot)
      (field "helmet" $slot) (field "chestplate" $slot) (field "leggings" $slot)
      (field "boots" $slot) (field "body" $slot)))
    (export "actor-equipment" (type $gear (eq $g)))
    (export "read-actor-equipment" (func (param "runtime-ids" (list u64))
      (result (result (list (option $gear)) (error string)))))
    (export "read-actor-effects" (func (param "runtime-ids" (list u64))
      (result (result (list (option (list $effect))) (error string)))))))
  (alias export $player-state "read-actor-effects" (func $read))
  (alias export $player-state "read-actor-equipment" (func $gear-read))
  (core module $memory-module
    (memory (export "memory") 1)
    (global $next (mut i32) (i32.const 4096))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $old i32)
      global.get $next local.get 2 i32.add i32.const 1 i32.sub
      i32.const 0 local.get 2 i32.sub i32.and local.tee $old
      local.get 3 i32.add global.set $next local.get $old))
  (core instance $mem (instantiate $memory-module))
  (alias core export $mem "memory" (core memory $memory))
  (alias core export $mem "realloc" (core func $realloc))
  (core func $lower (canon lower (func $read) (memory $memory) (realloc $realloc)))
  (core func $lower-gear (canon lower (func $gear-read) (memory $memory) (realloc $realloc)))
  (core module $code
    (import "host" "gear" (func $gear (param i32 i32 i32)))
    (import "host" "read" (func $read (param i32 i32 i32)))
    (import "host" "memory" (memory 1))
    (func (export "init"))
    (func (export "frame") (local $left i32)
      ;; Yield before either lookup. The next publication has no actors.
      i32.const 12000 local.set $left
      (loop $work local.get $left i32.const 1 i32.sub local.tee $left br_if $work)
      i32.const 512 i64.const 9 i64.store
      i32.const 512 i32.const 1 i32.const 256 call $gear
      i32.const 256 i32.load8_u if unreachable end
      i32.const 260 i32.load i32.load8_u i32.eqz if unreachable end
      i32.const 260 i32.load i32.load8_u offset=4 i32.eqz if unreachable end
      i32.const 512 i32.const 1 i32.const 256 call $read
      i32.const 256 i32.load8_u if unreachable end
      i32.const 260 i32.load i32.load8_u i32.eqz if unreachable end
      i32.const 260 i32.load i32.load offset=4 i32.load8_u i32.const 19 i32.ne if unreachable end))
  (core instance $host
    (export "gear" (func $lower-gear))
    (export "read" (func $lower))
    (export "memory" (memory $memory)))
  (core instance $run (instantiate $code (with "host" (instance $host))))
  (func (export "init") (canon lift (core func $run "init")))
  (func (export "frame") (canon lift (core func $run "frame"))))
