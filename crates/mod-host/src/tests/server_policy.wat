;; Labels itself with the first module the server disabled for it, or "none", and traps when
;; `revision` and `read` disagree.
(component
  (import "$HUD" (instance $hud
    (export "set-label" (func (param "text" string) (result (result (error string)))))))
  (import "$POLICY" (instance $server-policy
    (type $record (record
      (field "revision" u64)
      (field "disabled-modules" (list string))
      (field "disabled-features" (list string))
      (field "reason" (option string))))
    (export "policy" (type $policy (eq $record)))
    (export "read" (func (result $policy)))
    (export "revision" (func (result u64)))))
  (alias export $hud "set-label" (func $set-label))
  (alias export $server-policy "read" (func $read-policy))
  (alias export $server-policy "revision" (func $read-revision))
  (core module $memory-module
    (memory (export "memory") 1)
    (data (i32.const 0) "none")
    (global $next (mut i32) (i32.const 4096))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (local $old i32)
      global.get $next local.get 2 i32.add i32.const 1 i32.sub
      i32.const 0 local.get 2 i32.sub i32.and local.tee $old
      local.get 3 i32.add global.set $next local.get $old))
  (core instance $mem (instantiate $memory-module))
  (alias core export $mem "memory" (core memory $memory))
  (alias core export $mem "realloc" (core func $realloc))
  (core func $lower-label (canon lower (func $set-label) (memory $memory) (realloc $realloc)))
  (core func $lower-read (canon lower (func $read-policy) (memory $memory) (realloc $realloc)))
  (core func $lower-revision (canon lower (func $read-revision)))
  (core module $code
    (import "host" "label" (func $label (param i32 i32 i32)))
    (import "host" "read" (func $read (param i32)))
    (import "host" "revision" (func $revision (result i64)))
    (import "host" "memory" (memory 1))
    (func (export "init"))
    (func (export "frame")
      i32.const 256 call $read
      i32.const 256 i64.load call $revision i64.ne if unreachable end
      i32.const 268 i32.load
      if
        i32.const 264 i32.load i32.load
        i32.const 264 i32.load i32.load offset=4
        i32.const 512 call $label
      else
        i32.const 0 i32.const 4 i32.const 512 call $label
      end))
  (core instance $host
    (export "label" (func $lower-label))
    (export "read" (func $lower-read))
    (export "revision" (func $lower-revision))
    (export "memory" (memory $memory)))
  (core instance $run (instantiate $code (with "host" (instance $host))))
  (func (export "init") (canon lift (core func $run "init")))
  (func (export "frame") (canon lift (core func $run "frame"))))
