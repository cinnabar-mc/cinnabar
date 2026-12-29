(module
  (import "cinnabar:extension/terrain@0.1.0" "read-block-changes"
    (func $read (param i32 i32 i32 i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (global $frame (mut i32) (i32.const 0))
  ;; Only the second frame allocates, for one position.
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32) i32.const 128)
  (func (export "init"))
  (func (export "frame")
    (local $p i32)
    global.get $frame i32.const 1 i32.add global.set $frame
    global.get $frame i32.const 4 i32.eq if return end
    i32.const 0 i32.const 63 i32.const 0
    i32.const 2 i32.const 65 i32.const 2
    i32.const 0 call $read
    ;; Result tag, session, dimension, sequence, overflow, list pointer and length.
    i32.const 0 i32.load8_u if unreachable end
    i32.const 8 i64.load i64.const 1 i64.ne if unreachable end
    i32.const 16 i32.load if unreachable end
    i32.const 24 i64.load global.get $frame i32.const 1 i32.gt_u i64.extend_i32_u i64.ne if unreachable end
    i32.const 32 i32.load8_u if unreachable end
    i32.const 40 i32.load global.get $frame i32.const 2 i32.eq i32.ne if unreachable end
    global.get $frame i32.const 2 i32.eq if
      i32.const 36 i32.load local.tee $p i32.load i32.const 1 i32.ne if unreachable end
      local.get $p i32.load offset=4 i32.const 64 i32.ne if unreachable end
      local.get $p i32.load offset=8 i32.const 1 i32.ne if unreachable end
    end))
