(component
  (import "cinnabar:extension/gameplay@0.1.0" (instance $gameplay
    (type $v (record (field "x" f32) (field "y" f32) (field "z" f32)))
    (export "vector3" (type $vector3 (eq $v)))
    (type $i (record (field "right" f32) (field "forward" f32)
      (field "jump" bool) (field "sneak" bool) (field "sprint" bool)))
    (export "movement-input" (type $movement-input (eq $i)))
    $DECLARE
    (export "read-movement-input" (func (result (result (option $movement-input) (error string)))))
    (export "read-block-target" (func (result (result (option $vector3) (error string)))))
    (export "set-movement-input" (func (param "input" (option $OVERRIDE))
      (result (result (error string)))))))
  (alias export $gameplay "set-movement-input" (func $set))
  (core module $memory-module
    (memory (export "memory") 1)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 4096))
  (core instance $mem (instantiate $memory-module))
  (alias core export $mem "memory" (core memory $memory))
  (alias core export $mem "realloc" (core func $realloc))
  (core func $lower (canon lower (func $set) (memory $memory) (realloc $realloc)))
  (core module $code
    (import "host" "set" (func $set (param i32 $PARAMS i32 i32 i32 i32)))
    (import "host" "memory" (memory 1))
    (func (export "init"))
    (func (export "frame")
      i32.const 1 $ARGS i32.const 1 i32.const 0 i32.const 0 i32.const 256 call $set
      i32.const 256 i32.load8_u if unreachable end))
  (core instance $host (export "set" (func $lower)) (export "memory" (memory $memory)))
  (core instance $run (instantiate $code (with "host" (instance $host))))
  (func (export "init") (canon lift (core func $run "init")))
  (func (export "frame") (canon lift (core func $run "frame"))))
