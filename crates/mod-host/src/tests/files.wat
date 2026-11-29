(component
  (import "cinnabar:extension/files@0.1.0" (instance $files
    (type $m (enum "create" "append"))
    (export "write-mode" (type $mode (eq $m)))
    (export "write" (func (param "folder" string) (param "file" string)
      (param "mode" $mode) (param "data" (list u8)) (result (result (error string)))))))
  (alias export $files "write" (func $write))
  (core module $libc
    (memory (export "memory") 32)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 1024))
  (core instance $libc (instantiate $libc))
  (alias core export $libc "memory" (core memory $memory))
  (alias core export $libc "realloc" (core func $realloc))
  (core func $lowered (canon lower (func $write) (memory $memory) (realloc $realloc)))
  (core module $m
    (import "libc" "memory" (memory 32))
    (import "host" "write" (func $write (param i32 i32 i32 i32 i32 i32 i32 i32)))
    (func (export "init"))
    ;; Two one-byte paths, append, $BYTES bytes of data and the result at 64.
    (func (export "frame")
      i32.const 0 i32.const 1 i32.const 0 i32.const 1 i32.const 1
      i32.const 4096 i32.const $BYTES i32.const 64 call $write
      ;; The host must answer with an error, because no folder is open.
      (if (i32.eqz (i32.load8_u (i32.const 64))) (then unreachable))))
  (core instance $host (export "write" (func $lowered)))
  (core instance $i (instantiate $m
    (with "host" (instance $host)) (with "libc" (instance $libc))))
  (func (export "init") (canon lift (core func $i "init")))
  (func (export "frame") (canon lift (core func $i "frame"))))
