//! Packet mods built as components of the `packet-mod` world, called through generated bindings.

use super::{
    Direction, Guest, Outbound, PACKET_MOD_LOAD_DEADLINE, PACKET_MOD_TRANSFER_BYTES, PacketLink,
    SessionIdentity, SessionPack, limits::PacketLimits, link::PacketEnd, wasi,
};
use crate::{ModGrants, execution, runtime::exports};
use anyhow::{Context, Result};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use wasmtime::{
    Engine, Store,
    component::{Component, Linker, ResourceTable},
};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

pub(super) mod bindings {
    wasmtime::component::bindgen!({
        path: [
            "../experience-sdk/wit/client/deps/server-experience",
            "../experience-sdk/wit/session",
            "../mod-api/wit",
        ],
        world: "cinnabar:extension/packet-handler@0.1.0",
        imports: { default: trappable },
        exports: { default: async },
        additional_derives: [PartialEq, Eq],
    });
}

/// Store data: the locked-down WASI context, its resources, the memory limiter and the link to
/// the component's ordinary instance.
struct State {
    wasi: WasiCtx,
    table: ResourceTable,
    limits: PacketLimits,
    log: wasi::LogBudget,
    link: PacketEnd,
    started: Instant,
}

impl bindings::cinnabar::extension::packet_clock::Host for State {
    fn elapsed_ms(&mut self) -> Result<u64> {
        Ok(u64::try_from(self.started.elapsed().as_millis())?)
    }
}

impl bindings::cinnabar::extension::packet_link::Host for State {
    fn publish(&mut self, state: Vec<u8>) -> Result<bool> {
        Ok(self.link.publish(state))
    }

    fn read(&mut self) -> Result<Option<Vec<u8>>> {
        Ok(self.link.read())
    }
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// Whether a component with packet callbacks may also run as an ordinary mod.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OrdinaryPart {
    /// It lacks the ordinary `init` and `frame`.
    Absent,
    /// It exports them, but its packet callbacks link without an ordinary mod's imports.
    Optional,
    /// It imports what only its ordinary instance may use, which traps in the packet instance.
    Required,
}

/// A compiled component linked against WASI preview 2 only with the `wasi` grant.
#[derive(Clone)]
pub(super) struct Program {
    pre: bindings::PacketHandlerPre<State>,
    pub(super) ordinary: OrdinaryPart,
}

/// Defines everything a packet instance may use, replacing traps `linker` already holds for it.
fn link(linker: &mut Linker<State>, grants: &ModGrants) -> Result<()> {
    if grants.wasi {
        wasmtime_wasi::p2::add_to_linker_async(linker)?;
    }
    super::link_imports(linker)
}

impl Program {
    /// Compiles the component, checks its imports and exports, and reports its native image size.
    pub(super) fn new(
        engine: &Engine,
        workers: execution::CompileWorkers,
        bytes: &[u8],
        grants: &ModGrants,
    ) -> Result<(Self, usize)> {
        let component = workers
            .compile(engine, bytes, |engine, bytes| Component::new(engine, bytes))
            .context("compile packet mod")?;
        let image = component.image_range();
        let image_bytes = image.end as usize - image.start as usize;
        let mut ordinary = if exports::has_required(engine, &component) {
            OrdinaryPart::Optional
        } else {
            OrdinaryPart::Absent
        };
        let mut linker = Linker::new(engine);
        link(&mut linker, grants)?;
        let mut linked = linker.instantiate_pre(&component);
        if linked.is_err() && ordinary == OrdinaryPart::Optional {
            ordinary = OrdinaryPart::Required;
            linker = Linker::new(engine);
            linker.allow_shadowing(true);
            linker.define_unknown_imports_as_traps(&component)?;
            link(&mut linker, grants)?;
            linked = linker.instantiate_pre(&component);
        }
        let pre = linked.context("link packet mod")?;
        let pre = bindings::PacketHandlerPre::new(pre).context("packet mod exports")?;
        Ok((Self { pre, ordinary }, image_bytes))
    }

    /// Instantiates the component; its start function runs under the load deadline.
    pub(super) fn instantiate(
        &self,
        engine: &Engine,
        link: &Arc<PacketLink>,
    ) -> Result<Box<dyn Guest>> {
        let log = wasi::LogBudget::default();
        let mut store = Store::new(
            engine,
            State {
                wasi: wasi::builder(&log).build(),
                table: ResourceTable::new(),
                limits: PacketLimits::default(),
                log,
                link: PacketEnd::open(link),
                started: Instant::now(),
            },
        );
        store.limiter(|state| &mut state.limits);
        store.set_hostcall_fuel(PACKET_MOD_TRANSFER_BYTES);
        execution::arm_deadline(&mut store, PACKET_MOD_LOAD_DEADLINE);
        let deadline = wasi::CallDeadline::new(PACKET_MOD_LOAD_DEADLINE)?;
        let bindings = deadline.run(self.pre.instantiate_async(&mut store))?;
        Ok(Box::new(ComponentGuest {
            store,
            bindings,
            deadline,
        }))
    }
}

struct ComponentGuest {
    store: Store<State>,
    bindings: bindings::PacketHandler,
    deadline: wasi::CallDeadline,
}

impl Guest for ComponentGuest {
    fn arm(&mut self, deadline: Duration) {
        self.deadline.arm(deadline);
        self.store.data().log.refill();
        execution::arm_deadline(&mut self.store, deadline);
    }

    fn start(
        &mut self,
        identity: &SessionIdentity,
        client_data: &str,
        startup: &[u8],
    ) -> Result<Result<Vec<SessionPack>, String>> {
        self.deadline.run(
            self.bindings
                .call_start(&mut self.store, identity, client_data, startup),
        )
    }

    fn on_batch(
        &mut self,
        direction: Direction,
        batch: &[u8],
    ) -> Result<Result<Option<Vec<u8>>, String>> {
        self.deadline.run(
            self.bindings
                .call_on_batch(&mut self.store, direction, batch),
        )
    }

    fn tick(&mut self) -> Result<Result<Outbound, String>> {
        self.deadline.run(self.bindings.call_tick(&mut self.store))
    }

    fn stop(&mut self) -> Result<()> {
        self.deadline.run(self.bindings.call_stop(&mut self.store))
    }

    fn close_link(&mut self) {
        self.store.data_mut().link.close();
    }

    fn peak_memory(&self) -> usize {
        self.store.data().limits.peak()
    }
}
