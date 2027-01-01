(component
  (import "cinnabar:extension/chat-handling@0.1.0" (instance $types
    (type $k (enum "chat" "system" "whisper" "announcement" "translation"))
    (export "chat-line-kind" (type $kind (eq $k)))
    (type $s (record (field "name" string) (field "head" (option string))))
    (export "chat-sender" (type $sender (eq $s)))
    (type $c (record (field "kind" $kind) (field "source" (option string))
      (field "sender" (option $sender)) (field "text" string) (field "cancelled" bool)))
    (export "chat-message-context" (type (eq $c)))))
  (alias export $types "chat-message-context" (type $context))
  (import "cinnabar:extension/budget@0.1.0" (instance $budget
    (export "remaining-fuel" (func (result u64)))))
  (alias export $budget "remaining-fuel" (func $fuel))
  (core func $fuel-lowered (canon lower (func $fuel)))
  (core module $m
    (import "host" "fuel" (func $fuel (result i64)))
    (memory (export "memory") 1)
    (global $heap (mut i32) (i32.const 4096))
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      global.get $heap
      global.get $heap local.get 3 i32.add global.set $heap)
    (func (export "init"))
    (func (export "frame"))
    (func (export "handle") (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32)
        (param $text i32) (param $length i32) (param $cancelled i32) (result i32)
        (local $sender i32)
      $BODY
      ;; Return Chat, the incoming source, no claimed sender and the incoming line:
      ;; neither the source nor the sender fact may change.
      i32.const 512 i32.const 0 i32.store8
      i32.const 516 local.get $sender i32.store8
      i32.const 520 local.get 2 i32.store
      i32.const 524 local.get 3 i32.store
      i32.const 528 i32.const 0 i32.store8
      i32.const 552 local.get $text i32.store
      i32.const 556 local.get $length i32.store
      i32.const 560 local.get $cancelled i32.store8
      i32.const 4096 global.set $heap
      i32.const 512))
  (core instance $host (export "fuel" (func $fuel-lowered)))
  (core instance $i (instantiate $m (with "host" (instance $host))))
  (alias core export $i "memory" (core memory $memory))
  (alias core export $i "realloc" (core func $realloc))
  (func (export "init") (canon lift (core func $i "init")))
  (func (export "frame") (canon lift (core func $i "frame")))
  (func (export "handle-chat-message") (param "ctx" $context) (result $context)
    (canon lift (core func $i "handle") (memory $memory) (realloc $realloc))))
