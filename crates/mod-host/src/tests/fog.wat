(component
  (import "$ENVIRONMENT" (instance $environment
    (type $mediums-type (flags "air" "water" "lava" "powder-snow"))
    (export "fog-mediums" (type $mediums (eq $mediums-type)))
    (export "set-hidden-visuals" (func (param "names" (list string)) (result (result (error string)))))
    (export "set-fog-suppression" (func (param "mediums" $mediums) (result (result (error string)))))))
  (alias export $environment "set-hidden-visuals" (func $hidden))
  (alias export $environment "set-fog-suppression" (func $fog))
  (core module $memory-module
    (memory (export "memory") 1)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 32768))
  (core instance $mem (instantiate $memory-module))
  (alias core export $mem "memory" (core memory $memory))
  (alias core export $mem "realloc" (core func $realloc))
  (core func $lower-hidden (canon lower (func $hidden) (memory $memory) (realloc $realloc)))
  (core func $lower-fog (canon lower (func $fog) (memory $memory) (realloc $realloc)))
  (core module $code
    (import "host" "hidden" (func $hidden (param i32 i32 i32)))
    (import "host" "fog" (func $fog (param i32 i32)))
    (import "host" "memory" (memory 1))
    (data (i32.const 64) "nausea")
    (data (i32.const 80) "darkness")
    (data (i32.const 128) "\40\00\00\00\06\00\00\00\50\00\00\00\08\00\00\00")
    (func $hide (param i32 i32)
      local.get 0 local.get 1 i32.const 512 call $hidden
      i32.const 512 i32.load8_u i32.const $ERROR i32.ne if unreachable end)
    ;; Sets the suppressed mediums to a bit mask: air 1, water 2, lava 4, powder snow 8.
    (func $set (param i32)
      local.get 0 i32.const 512 call $fog
      i32.const 512 i32.load8_u i32.const $ERROR i32.ne if unreachable end)
    (func (export "init") $INIT)
    (func (export "frame") $FRAME))
  (core instance $host
    (export "hidden" (func $lower-hidden))
    (export "fog" (func $lower-fog))
    (export "memory" (memory $memory)))
  (core instance $run (instantiate $code (with "host" (instance $host))))
  (func (export "init") (canon lift (core func $run "init")))
  (func (export "frame") (canon lift (core func $run "frame"))))
