# Optional acceptance plugin and diagnostics

`acceptance` owns timed runs (`--acceptance-seconds`, `--metrics-out`): the world-ready
gate, mutation timing, the timed exit with its metrics file, and bounded audio wire
observations. The app enables it through the default
`acceptance` feature; `--no-default-features` leaves it out of the app's production
dependency graph. Its CLI options fail before startup when that feature is absent.

The existing gameplay adapter still requests an `AcceptanceRun` deadline resource.
To leave step 4's code untouched, the app supplies an empty deadline observation
only when the feature is disabled. It always reports no deadline and owns no
evidence state. The enabled build uses the real acceptance resource. This host
compatibility seam can disappear when gameplay accepts its own deadline observation.
The no-feature production build compiles and excludes the acceptance dependency.
It currently reports five dead-code warnings for evidence-only accessors in the
unchanged gameplay/session files. The existing app test suite assumes the default
feature; it is compiled and run in that configuration.

The always-on `diagnostics` crate owns frame/asset/pipeline metrics, shared marker
identifiers and bounded file reads. Production telemetry and startup still need
these services when acceptance is disabled. This is the original metrics schema
and marker vocabulary, with no additional authority or acceptance state. It has no
Bevy or `protocol` dependency; the app owns the build-identity resource that
telemetry passes into its markers.

## Observations and commands

`WorldReadyObservation` captures one frame's committed cohort, stream counters,
transport fence, visible/rendered counts and mutation target facts.
The optional crate does not own `ClientWorld`, `NetworkHandle` or gameplay state; the
app passes a callback that starts the stream's timed session once the gate settles.

The app discards completed movement tick records every frame, with or without the
feature: a full bounded queue stops physics.

`finish_acceptance_run` writes the metrics file and returns an ordinary `AppExit`
request. The app then shuts down its network handle and writes the exit message.
Acceptance never acquires or closes a transport directly.

Audio wire observations run before catalog admission at the existing committed
FIFO observation point. They remain bounded to four rows per session and record
only the fixed critical-hit sound's decoded fields. They make no audibility claim.

## Ordering and behavior

The runtime keeps explicit system ordering. Readiness runs after the world and
render publication observations; the timed exit follows network send, UI
publication, metrics and menu recovery. The optional plugin installs only its owned
resources and the runtime schedules its systems at those existing boundaries.

The architecture policy rejects reverse app/session/gameplay dependencies and source
access from the extracted crates.
