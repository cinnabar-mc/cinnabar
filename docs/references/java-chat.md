# Built-in chat

Chat defaults depend on the platform:

| Platform | Chat Position | Chat Input |
| --- | --- | --- |
| Phones and tablets (Android, iOS) | **Top** | **Bedrock** |
| Computers (Windows, macOS, Linux) | **Bottom** | **Java** |

Attached keyboards, controllers and touchscreens do not change them. Both
choices live in Chat settings. Profiles without saved values use the platform's
defaults, and Reset Chat Settings restores them. Saved choices carry over on
upgrade.

The chat editor and input host handle sending, pasting, sent history, and
command completion in both styles. The built-in pack owns the chat screen,
suggestions and HUD history. Other server HUD widgets use the pack stack.

HUD and Java-style history rows are 9 GUI px per line, with 1 px above and below
7 px capitals. Opening the Java-style input leaves those lines in place. At whole
font sizes and the default line spacing, row edges land on whole physical pixels at every GUI
scale and display scale, so translucent backgrounds meet without overlapping.
Fractional font sizes or spacing can still overlap by one pixel, because images
round their size up.

With Bottom placement, Java-style focused history ends at the same offset as
HUD chat. The Java input bar and history share the pack's chat width.
History stays visible while chat is open, with suggestions overlaying it
immediately above the input.

**Chat Position** offers **Top** and **Bottom**. The preference moves HUD
notifications and Java-style focused history. Top notifications reserve
space for the position and days-played labels.

**Chat Input**, next to Chat Position, chooses how the open chat looks. **Java**
uses the compact layout described above. **Bedrock** draws the pinned pack's
`chat.chat_screen_content`, with a full-screen backdrop, Exit header, history
anchored above the full-width input bar, and settings and send buttons. In this
mode the Java line and suggestion backgrounds are hidden, history ignores Top placement and
gives way to command completions as vanilla's does. History text keeps
vanilla's flush-left position instead of Java's 4 px inset. Completions rest on
the input bar, and a list longer than the completion area fills it from the
top, as a live 1.26.60.4 client showed on 2026-11-05. The built-in pack keeps
the completion grid at its rows' natural height, at the top of a panel that fits
it up to that area and rests on the input bar; the panel clips rows past its
bottom edge. Vanilla's own grid fills the area,
and the native rule that places its rows at the bottom has not been identified.
A server pack that restyles the chat screen without this override therefore
lists completions from the top. Vanilla also ends a truncated list with a `...`
row, which is not drawn yet. Top or Bottom still places
HUD notifications. The Java-look pack keeps screen animations off in both modes,
so vanilla's slide-in transition is not drawn. A live 1.26.60.4 client showed the
same arrangement on 2026-11-05.

**Bedrock Hotbar Position**, on by default, lifts the Java-look hotbar to
vanilla desktop's height: the pinned pack's hotbar ends 1.5 GUI px above the
bottom edge. Status rows, XP bar, offhand, the unframed item name, and
bottom-placed HUD chat and Java-style history rise with it.
A [framed item name](../reference/selected-item-hud-label.md)
uses Bedrock spacing. Turning the setting off keeps Java's flush hotbar.

Incoming messages retain their full resolved text in both HUD notifications and
open history. The compact-label presentation budget must not trim chat: one
packet can contain a formatted guide with several paragraphs, and a byte prefix
can remove its later paragraphs even though the receive store retained them.
Chat color, mention highlighting and server content filters receive the complete
text. Existing wrapping, scrolling, visibility and message retention still apply.

Original synthetic regressions cover long Cyrillic messages, paragraph breaks,
formatting, translation parameters and the retained HUD's idle path. Inspected CPU
snapshots show the complete message in both HUD and open history on Linux at
1280×720, GUI scale 2 and DPI 1. Contributor gameplay captures show a server guide's
previously truncated map footer remaining visible in HUD chat. Existing protocol,
layout and retained-history limits still need native qualification.

## Vanilla rules

| Rule | Behaviour |
| --- | --- |
| Chat controller | Own clipboard paste and binding registration. Current binding implementation details remain unverified. |
| Sending | Send the message or dismiss blank input. |
| Sent history | Select previously sent messages. |

- Vanilla `v1.26.50.4/full/resource_pack/ui/chat_screen.json:308`: the
  `messages_factory` and scrolling panel, including jump-to-bottom on update.
  Lines 339 and 523 define the editor content binding and autocomplete rows;
  line 948 defines the chat screen and cancel mappings. `ui/ui_common.json:4427`
  defines the scroll view, and `ui/hud_screen.json:3574` defines HUD input policy.
  `texts/en_US.lang:584` supplies the existing chat title localization.

The offline snapshots composite the real carrier's UI over a plain backdrop.
They verify overlay geometry and HUD layering, not live world rendering or
target-platform visual parity.
