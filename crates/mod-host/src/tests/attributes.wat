(component
  (import "$PLAYER_STATE" (instance $player-state
    (type $row (record
      (field "name" string) (field "current" f32) (field "minimum" f32) (field "maximum" f32)
      (field "default-value" (option f32))))
    (export "attribute" (type $attribute (eq $row)))
    (type $record (record
      (field "session" u64) (field "dimension" s32) (field "rows" (list $attribute))))
    (export "attributes" (type $attributes (eq $record)))
    (export "read-attributes"
      (func (result (result (option $attributes) (error string)))))))
  (alias export $player-state "read-attributes" (func $read))
  (core module $memory-module
    (memory (export "memory") 1)
    (global $next (mut i32) (i32.const 4096))
    (func (export "reset") i32.const 4096 global.set $next)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $old i32)
      global.get $next local.get 2 i32.add i32.const 1 i32.sub
      i32.const 0 local.get 2 i32.sub i32.and local.tee $old
      local.get 3 i32.add global.set $next local.get $old))
  (core instance $mem (instantiate $memory-module))
  (alias core export $mem "memory" (core memory $memory))
  (alias core export $mem "realloc" (core func $realloc))
  (alias core export $mem "reset" (core func $reset))
  (core func $lower (canon lower (func $read) (memory $memory) (realloc $realloc)))
  (core module $code
    (import "host" "read" (func $read (param i32)))
    (import "host" "reset" (func $reset))
    (import "host" "memory" (memory 1))
    (func (export "init") $INIT)
    (func (export "frame") $FRAME))
  (core instance $host
    (export "read" (func $lower))
    (export "reset" (func $reset))
    (export "memory" (memory $memory)))
  (core instance $run (instantiate $code (with "host" (instance $host))))
  (func (export "init") (canon lift (core func $run "init")))
  (func (export "frame") (canon lift (core func $run "frame"))))
