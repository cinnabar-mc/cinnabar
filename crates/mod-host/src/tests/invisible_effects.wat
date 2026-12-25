;; Traps in `init` if the effects are already known, and exhausts its fuel in `frame`.
(component
  (import "$FACTS" (instance $facts
    (export "read-invisible-effects" (func (result (result (list s32) (error string)))))))
  (alias export $facts "read-invisible-effects" (func $read))
  (core module $memory-module
    (memory (export "memory") 1)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 64))
  (core instance $mem (instantiate $memory-module))
  (alias core export $mem "memory" (core memory $memory))
  (alias core export $mem "realloc" (core func $realloc))
  (core func $lower-read (canon lower (func $read) (memory $memory) (realloc $realloc)))
  (core module $code
    (import "host" "read" (func $read (param i32)))
    (import "host" "memory" (memory 1))
    (func (export "init")
      i32.const 0 call $read
      i32.const 0 i32.load8_u i32.eqz if unreachable end)
    (func (export "frame") (loop $forever br $forever)))
  (core instance $host
    (export "read" (func $lower-read))
    (export "memory" (memory $memory)))
  (core instance $run (instantiate $code (with "host" (instance $host))))
  (func (export "init") (canon lift (core func $run "init")))
  (func (export "frame") (canon lift (core func $run "frame"))))
