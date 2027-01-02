//! The guest's callbacks, found and type-checked once. Every component exports `init` and
//! `frame`; each `player-mod` event export is optional, and a missing one is never called.

use super::{State, player_mod};
use crate::{DataSource, ModEvent};
use anyhow::{Context, Result, bail};
use wasmtime::{
    Engine, Store,
    component::{
        Component, ComponentNamedList, Instance, InstancePre, Lift, Lower, TypedFunc,
        types::ComponentItem,
    },
};

type Index = Option<u32>;
/// A collection name and the index of a row in it.
type Row = Option<(String, u32)>;
type KeyParams = (String, Option<player_mod::GuestStack>, Row);
const INIT: &str = "init";
const FRAME: &str = "frame";
const FILTER: &str = "filter-actions";
const SOUND: &str = "handle-sound";
const TELEPORT: &str = "handle-teleport";
const CHAT_SEND: &str = "handle-chat-send";
const CHAT_MESSAGE: &str = "handle-chat-message";

/// Only top-level decision exports pin a guest to uninterrupted execution. Wasmtime still
/// validates the component and the linker checks these signatures before instantiation.
pub(crate) fn has_decision_export(binary: &[u8]) -> Result<bool> {
    use wasmparser::{Parser, Payload};
    let mut depth = 0usize;
    for payload in Parser::new(0).parse_all(binary) {
        match payload? {
            Payload::ModuleSection { .. } | Payload::ComponentSection { .. } => depth += 1,
            Payload::End(_) => depth = depth.saturating_sub(1),
            Payload::ComponentExportSection(exports) if depth == 0 => {
                for export in exports {
                    if matches!(
                        export?.name.0,
                        FILTER | SOUND | TELEPORT | CHAT_SEND | CHAT_MESSAGE
                    ) {
                        return Ok(true);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(false)
}

/// Completes both canonical ABI entries on the store's own execution interface. A trap in
/// post-return invalidates the result just as a trap in the callback does.
pub(super) fn call_finished<P, R>(
    func: &TypedFunc<P, R>,
    store: &mut Store<State>,
    params: P,
) -> Result<R>
where
    P: ComponentNamedList + Lower,
    R: ComponentNamedList + Lift + 'static,
{
    if store.engine().is_async() {
        let result = crate::execution::complete(func.call_async(&mut *store, params))?;
        crate::execution::complete(func.post_return_async(store))?;
        Ok(result)
    } else {
        let result = func.call(&mut *store, params)?;
        func.post_return(store)?;
        Ok(result)
    }
}

/// Whether `component` exports `init` and `frame` with the signatures every ordinary mod has, read
/// from its types without linking it.
pub(crate) fn has_required(engine: &Engine, component: &Component) -> bool {
    let exports = component.component_type();
    [INIT, FRAME].iter().all(|name| {
        matches!(exports.get_export(engine, name), Some(ComponentItem::ComponentFunc(func))
            if func.params().next().is_none() && func.results().next().is_none())
    })
}

/// Defines the optional callback signatures once for admission and live instances.
macro_rules! event_callbacks {
    ($($field:ident: $params:ty = $name:literal => $event:pat),* $(,)?) => {
        #[derive(Clone, Default)]
        struct Events {
            $($field: Option<TypedFunc<$params, ()>>),*
        }

        impl Events {
            /// Finds each optional event callback using its declared signature.
            fn find(store: &mut Store<State>, instance: &Instance) -> Result<Self> {
                Ok(Self { $($field: typed(store, instance, $name)?),* })
            }

            /// Checks event exports without instantiating or calling the component.
            fn check(pre: &InstancePre<State>) -> Result<()> {
                $(check::<$params>(pre, $name, false)?;)*
                Ok(())
            }

            /// Whether the matching optional callback is present before reserving its lane.
            fn handles(&self, event: &ModEvent) -> bool {
                match event { $($event => self.$field.is_some()),* }
            }

            /// Whether at least one optional event callback is present.
            fn has_events(&self) -> bool {
                $(self.$field.is_some())||*
            }
        }
    };
}

event_callbacks! {
    screen_changed: (Option<player_mod::Layout>,) = "screen-changed" => ModEvent::ScreenChanged(_),
    action: (String, Index) = "action" => ModEvent::Action { .. },
    secondary: (String, Index) = "secondary-action" => ModEvent::SecondaryAction { .. },
    scrolled: (f64, f64, f64, player_mod::Modifiers) = "scrolled" => ModEvent::Scrolled { .. },
    text: (String, String) = "text-changed" => ModEvent::TextChanged { .. },
    key: KeyParams = "key" => ModEvent::Key { .. },
    data_changed: (Vec<player_mod::DataSource>,) = "data-changed" => ModEvent::DataChanged(_),
    view_closed: () = "view-closed" => ModEvent::ViewClosed,
}

/// Canonical signature of an event handler taking and returning its context.
type Handler<C> = TypedFunc<(C,), (C,)>;

#[derive(Clone)]
pub(super) struct Exports {
    frame: TypedFunc<(), ()>,
    events: Events,
    filter: Option<TypedFunc<(super::ActionFrame,), (super::ActionVerdict,)>>,
    sound_handler: Option<Handler<crate::SoundContext>>,
    teleport_handler: Option<Handler<crate::TeleportContext>>,
    chat_send_handler: Option<Handler<crate::ChatSendContext>>,
    chat_message_handler: Option<Handler<crate::ChatMessageContext>>,
}

impl Exports {
    /// Checks the required and optional callback contracts without executing guest code.
    pub(super) fn check(pre: &InstancePre<State>) -> Result<()> {
        check::<()>(pre, INIT, true)?;
        check::<()>(pre, FRAME, true)?;
        Events::check(pre)?;
        check_result::<(crate::SoundContext,), (crate::SoundContext,)>(pre, SOUND, false)?;
        check_result::<(crate::TeleportContext,), (crate::TeleportContext,)>(pre, TELEPORT, false)?;
        check_result::<(crate::ChatSendContext,), (crate::ChatSendContext,)>(
            pre, CHAT_SEND, false,
        )?;
        check_result::<(crate::ChatMessageContext,), (crate::ChatMessageContext,)>(
            pre,
            CHAT_MESSAGE,
            false,
        )?;
        check_result::<(super::ActionFrame,), (super::ActionVerdict,)>(pre, FILTER, false)
    }

    /// Finds the callbacks after admission has checked their signatures.
    pub(super) fn find(
        store: &mut Store<State>,
        instance: &Instance,
    ) -> Result<(TypedFunc<(), ()>, Self)> {
        let (Some(init), Some(frame)) = (
            instance.get_func(&mut *store, INIT),
            instance.get_func(&mut *store, FRAME),
        ) else {
            bail!("component lacks init or frame");
        };
        let events = Events::find(store, instance)?;
        Ok((
            init.typed(&*store)?,
            Self {
                frame: frame.typed(&*store)?,
                events,
                filter: typed(store, instance, FILTER)?,
                sound_handler: typed(store, instance, SOUND)?,
                teleport_handler: typed(store, instance, TELEPORT)?,
                chat_send_handler: typed(store, instance, CHAT_SEND)?,
                chat_message_handler: typed(store, instance, CHAT_MESSAGE)?,
            },
        ))
    }

    /// Whether this component explicitly exports `handle-sound`.
    pub(super) fn has_sound_handler(&self) -> bool {
        self.sound_handler.is_some()
    }

    /// Whether this component explicitly exports `handle-teleport`.
    pub(super) fn has_teleport_handler(&self) -> bool {
        self.teleport_handler.is_some()
    }

    /// Whether this component explicitly exports `handle-chat-send`.
    pub(super) fn has_chat_send_handler(&self) -> bool {
        self.chat_send_handler.is_some()
    }

    /// Whether this component explicitly exports `handle-chat-message`.
    pub(super) fn has_chat_message_handler(&self) -> bool {
        self.chat_message_handler.is_some()
    }

    /// Calls `handle-sound` without publishing ordinary frame output.
    pub(super) fn handle_sound(
        &self,
        store: &mut Store<State>,
        ctx: crate::SoundContext,
    ) -> Result<crate::SoundContext> {
        call_handler(self.sound_handler.as_ref(), store, ctx, SOUND)
    }

    /// Calls `handle-teleport` without publishing ordinary frame output.
    pub(super) fn handle_teleport(
        &self,
        store: &mut Store<State>,
        ctx: crate::TeleportContext,
    ) -> Result<crate::TeleportContext> {
        call_handler(self.teleport_handler.as_ref(), store, ctx, TELEPORT)
    }

    /// Calls `handle-chat-send` without publishing ordinary frame output.
    pub(super) fn handle_chat_send(
        &self,
        store: &mut Store<State>,
        ctx: crate::ChatSendContext,
    ) -> Result<crate::ChatSendContext> {
        call_handler(self.chat_send_handler.as_ref(), store, ctx, CHAT_SEND)
    }

    /// Calls `handle-chat-message` without publishing ordinary frame output.
    pub(super) fn handle_chat_message(
        &self,
        store: &mut Store<State>,
        ctx: crate::ChatMessageContext,
    ) -> Result<crate::ChatMessageContext> {
        call_handler(self.chat_message_handler.as_ref(), store, ctx, CHAT_MESSAGE)
    }

    /// Whether this component explicitly opts into action filtering.
    pub(super) fn has_filter(&self) -> bool {
        self.filter.is_some()
    }

    /// Executes and finishes a synchronous verdict before any input is changed.
    pub(super) fn filter(
        &self,
        store: &mut Store<State>,
        frame: super::ActionFrame,
    ) -> Result<super::ActionVerdict> {
        let filter = self
            .filter
            .as_ref()
            .context("component lacks filter-actions")?;
        let (verdict,) = call_finished(filter, store, (frame,))?;
        Ok(verdict)
    }

    /// Whether the component exports any event callback.
    pub(super) fn has_events(&self) -> bool {
        self.events.has_events()
    }

    /// Skips absent optional callbacks before consuming an event or loading allowance.
    pub(super) fn handles_event(&self, event: &ModEvent) -> bool {
        self.events.handles(event)
    }

    /// Whether the component reads the session in `data-changed`, which gives `init` the load
    /// budget.
    pub(super) fn loads_session(&self) -> bool {
        self.events.data_changed.is_some()
    }

    /// Keeps decision-handler instances synchronous at the host boundary.
    pub(super) fn frame(&self, store: &mut Store<State>) -> Result<()> {
        call_finished(&self.frame, store, ())
    }

    /// A suspended frame needs only its typed export, independent of the event handlers.
    pub(super) fn frame_export(&self) -> TypedFunc<(), ()> {
        self.frame
    }

    /// Wasmtime 36 requires both async entries on an async store. Post-return may itself
    /// suspend or trap, so publication must wait for its successful completion.
    pub(super) async fn frame_async(
        frame: TypedFunc<(), ()>,
        store: &mut Store<State>,
    ) -> Result<()> {
        frame.call_async(&mut *store, ()).await?;
        frame.post_return_async(store).await
    }

    /// A shared decision store must remain available for immediate native decisions.
    pub(super) fn requires_synchronous_frames(&self) -> bool {
        self.has_filter()
            || self.has_sound_handler()
            || self.has_teleport_handler()
            || self.has_chat_send_handler()
            || self.has_chat_message_handler()
    }

    pub(super) fn event(&self, store: &mut Store<State>, event: &ModEvent) -> Result<()> {
        fn call<P: ComponentNamedList + Lower>(
            func: Option<&TypedFunc<P, ()>>,
            store: &mut Store<State>,
            params: P,
        ) -> Result<()> {
            let Some(func) = func else {
                return Ok(());
            };
            call_finished(func, store, params)
        }
        let events = &self.events;
        match event {
            ModEvent::ScreenChanged(layout) => call(
                events.screen_changed.as_ref(),
                store,
                (layout.as_ref().map(player_mod::layout),),
            ),
            ModEvent::Action { id, index } => {
                call(events.action.as_ref(), store, (id.clone(), *index))
            }
            ModEvent::SecondaryAction { id, index } => {
                call(events.secondary.as_ref(), store, (id.clone(), *index))
            }
            ModEvent::Scrolled {
                delta,
                x,
                y,
                modifiers,
            } => call(
                events.scrolled.as_ref(),
                store,
                (*delta, *x, *y, player_mod::modifiers(*modifiers)),
            ),
            ModEvent::TextChanged { control, text } => {
                call(events.text.as_ref(), store, (control.clone(), text.clone()))
            }
            ModEvent::Key { id, hovered, row } => call(
                events.key.as_ref(),
                store,
                (
                    id.clone(),
                    hovered.as_ref().map(player_mod::stack),
                    row.clone(),
                ),
            ),
            ModEvent::DataChanged(sources) => {
                let sources = sources
                    .iter()
                    .map(|source| match source {
                        DataSource::Items => player_mod::DataSource::Items,
                        DataSource::Recipes => player_mod::DataSource::Recipes,
                    })
                    .collect();
                call(events.data_changed.as_ref(), store, (sources,))
            }
            ModEvent::ViewClosed => call(events.view_closed.as_ref(), store, ()),
        }
    }
}

/// Type-checks an exported callback, allowing absence only for optional events.
fn check<P>(pre: &InstancePre<State>, name: &str, required: bool) -> Result<()>
where
    P: ComponentNamedList + Lower,
{
    check_result::<P, ()>(pre, name, required)
}

/// Checks an optional callback including its returned transaction.
fn check_result<P, R>(pre: &InstancePre<State>, name: &str, required: bool) -> Result<()>
where
    P: ComponentNamedList + Lower,
    R: ComponentNamedList + Lift,
{
    let component = pre.component().component_type();
    match component.get_export(pre.engine(), name) {
        Some(ComponentItem::ComponentFunc(func)) => func
            .typecheck::<P, R>(&pre.instance_type())
            .with_context(|| format!("export {name} has another signature")),
        None if !required => Ok(()),
        None => bail!("component lacks {name}"),
        Some(_) => bail!("export {name} is not a callback"),
    }
}

/// The export `name` checked against its `player-mod` signature; none when it is absent.
fn typed<P, R>(
    store: &mut Store<State>,
    instance: &Instance,
    name: &str,
) -> Result<Option<TypedFunc<P, R>>>
where
    P: ComponentNamedList + Lower,
    R: ComponentNamedList + Lift,
{
    instance
        .get_func(&mut *store, name)
        .map(|func| {
            func.typed(&*store)
                .with_context(|| format!("export {name} has another signature"))
        })
        .transpose()
}

/// Calls one exported handler and finishes it before its returned context is used. Errors name
/// the handler.
fn call_handler<
    C: wasmtime::component::Lower + wasmtime::component::Lift + Send + Sync + 'static,
>(
    handler: Option<&Handler<C>>,
    store: &mut Store<State>,
    ctx: C,
    name: &str,
) -> Result<C> {
    let handler = handler.with_context(|| format!("component lacks {name}"))?;
    let failed = || format!("{name} failed");
    let (returned,) = call_finished(handler, store, (ctx,)).with_context(failed)?;
    Ok(returned)
}
