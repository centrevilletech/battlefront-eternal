# Controller layouts (default)

Battlefront Eternal reads Xbox, PlayStation (DualShock 4, DualSense), Switch Pro and most other USB and
Bluetooth pads, and the Steam Deck's own controls. Buttons are named by their position, so the same
place does the same thing on every pad: the bottom face button is A on Xbox, × on PlayStation and B on
Switch. The defaults follow each game's own console controls. Every button can be changed in
**Options > Controller Options > Button Layout**, per game and per seat. Controller Options also
lets you adjust the stick dead zone, movement threshold, look sensitivity, response curve and
acceleration, invert look, vibration and aim assist.

Glyph key: Xbox / PlayStation / Switch. LB/L1/L, RB/R1/R are the shoulder buttons; LT/L2/ZL, RT/R2/ZR the
triggers; LS and RS a click of the left and right stick.

## Both games, everywhere

| Button | Action |
| --- | --- |
| Left stick | Move (on foot and driving); pitch and turn (flying) |
| Right stick | Look and aim (on foot and driving); throttle (flying) |
| RT / R2 / ZR | Primary fire |
| LT / L2 / ZL | Secondary fire (2005 heroes: Force power) |
| Y / △ / X | Use, enter and leave vehicles |
| Back / Share / − | Tap: map. Hold: scoreboard |
| Start / Options / + | Pause |

## Star Wars: Battlefront (2004)

```
                 LT  secondary fire              RT  primary fire
                 LB  switch secondary            RB  switch primary / position

        Back  map (hold: scoreboard)       Start  pause
                                                       Y  use / enter vehicle
   Left stick  move                              X  reload        B  crouch (tap twice: prone)
                                                       A  jump (jet pack)
        D-pad  squad: up move out, down hold,     Right stick  look, click to zoom
               left at ease, right follow me
```

| Button | On foot | Vehicle | Starfighter |
| --- | --- | --- | --- |
| A / × / B | Jump (again in the air: jet pack) | | Take off / land |
| B / ○ / A | Crouch; tap twice quickly: prone | | |
| X / □ / Y | Reload | | |
| Y / △ / X | Use / enter vehicle | Leave vehicle | Leave vehicle |
| LB / L1 / L | Switch secondary weapon | | |
| RB / R1 / R | Switch primary weapon | Switch position | Switch position |
| RS (click) | Zoom | Zoom | Zoom |
| D-pad | Squad: move out, hold, at ease, follow me | same | same |

## Star Wars: Battlefront II (2005)

```
                 LT  secondary fire / Force power      RT  primary fire
                 LB  next secondary / saber block      RB  next primary / switch position

        Back  map (hold: scoreboard)            Start  pause
                                                        Y  use / enter vehicle
   Left stick  move, click to sprint              X  reload         B  crouch (running: roll)
                                                        A  jump
        D-pad  up squad order, down target,       Right stick  look, click to zoom
               left accept hero, right decline
```

| Button | On foot | Hero | Vehicle | Starfighter | Turret |
| --- | --- | --- | --- | --- | --- |
| A / × / B | Jump (jet pack: twice) | Jump (Force jump: twice) | Brake | Take off / land | |
| B / ○ / A | Crouch; while running: roll | Crouch; while running: roll | | Evasive manoeuvre | |
| X / □ / Y | Reload | Target | Target | Lock on / switch targets | Target |
| Y / △ / X | Use / enter | Use / enter | Leave | Leave | Leave |
| LB / L1 / L | Next secondary weapon | Saber block | | Loop | |
| RB / R1 / R | Next primary weapon | Next Force power | Switch position | Switch position | Switch position |
| LS (click) | Sprint | Sprint | Boost | Zoom | Zoom |
| RS (click) | Zoom | Zoom | Zoom | Thrusters (boost) | Zoom |
| D-pad up | Squad order | | Squad order | Squad order | |
| D-pad down | Target an enemy | | | Change view | |
| D-pad left / right | Accept / decline a hero offer | same | same | same | same |

On foot, aim at a friendly AI soldier and press D-pad up to call him
to follow. Aim at him again and press D-pad up to dismiss him, or hold it for
a second to dismiss everyone who follows you. The default keyboard bindings
are F4 and Numpad 4.

## Feel

| Setting | Default | Range |
| --- | --- | --- |
| Stick dead zone | 18% | 0 to 50% |
| Movement threshold | 10% | 0 to 50% of the travel left after the dead zone, per axis |
| Look sensitivity | 100% | 20 to 220% |
| Look response curve | 2.0 (small pushes aim finely, a full push turns at full speed) | 1.0 (linear) to 3.0 |
| Look acceleration | 40% faster after holding the stick fully over for 0.4 s | 0 to 100% |
| Invert look | Off | |
| Vibration | Medium (Linux and Windows) | Off, Low, Medium, High. Dual-motor pulses scale by weapon class, incoming damage, explosion distance, vehicle crashes, hard landings, saber clashes, Force powers, and one firm pulse on death, and cut to zero on pause, battle exit, focus loss, or disconnect |
| Aim assist | On. In Instant Action the reticle slows over a visible enemy, gently follows it when the left stick leaves the dead zone and bends a shot slightly toward it. Online only the slowdown applies, and only on servers whose host turned on [Controller Aim Assist](native-server.md#optional-gameplay-rules). | |
| Menu confirm | Bottom face button (A / × / B) | Bottom or Right (B / ○ / A), useful for Nintendo-style A-to-confirm menus without changing battle bindings |

As a soldier or hero, push the left stick a little to walk and farther to move faster.
Once either axis passes the movement threshold, both axes steer you, so you
can ease sideways while moving forward. Full travel gives normal running speed.
In Battlefront II, hold Sprint and push firmly forward to build up speed. The
crouch button rolls with a strong forward or sideways push. With a light push
or the stick straight back, it crouches. In Battlefront (2004), push firmly sideways to dive
when you jump. Holding a movement key gives the keyboard control of
movement until you release it. A rolling droideka turns only when the sideways
push crosses the threshold.

If a light push starts your character moving, raise **Movement Threshold** in
**Options > Controller Options**. At 0%, movement starts as soon as the left stick
leaves the dead zone. At the default 10%, a straight push with the default 18%
dead zone starts movement just past 26% of full travel. The setting applies on
foot in both games, including heroes. It leaves aiming, driving, flying and menu
navigation alone. **Reset** on this page restores the default tuning and keeps
your button layouts.

The menus work with the pad too: the D-pad moves, the confirm button selects, the opposite face button goes back, the right stick moves a pointer for anything else, and text boxes take letters from the D-pad.

In **Instant Action**, open **Take a ready-made list** and use the D-pad
to browse. Confirm to replace your playlist or go back to keep it. In
**Host a Server**, use the shoulder buttons to move between fields.
In a text box, Start moves to the next field. Open a list with the
confirm button, then use the D-pad to choose a row. To launch the
session, select **Start Server** and confirm.
In **Direct Connection**, the shoulder buttons move between the address, the
port and the **Connect**, **Watch** and **Cancel** buttons. Start connects from
either text box. On the buttons, the D-pad moves and the confirm button selects.

You can also hold the confirm button and drag with the right stick to
scroll a panel.

## Vibration in Battlefront II

In **Options > Controller Options**, set **Vibration** to Off, Low, Medium
or High. The setting applies to both motors, even with sound muted. You
can play in Instant Action and online with all mods disabled. You need a
controller and driver that support vibration. A pad without motors still
works for input. See the platform notes below for macOS and Switch Pro.

When you fire, each motor uses the strength and timing set for that weapon.
Missing settings come from the weapon class. A strength or duration of
zero turns that motor off. A shotgun gives one kick for the whole blast.
Online, a shot you already felt won't kick again when the server reports it.

Some weapons build up vibration while you hold the trigger. Cancelling
the charge stops it without a kick. Switching weapons stops the old
weapon's vibration, including any kick that was due to start later.
Hits on your soldier, hero or vehicle take priority over weapon vibration.
Dying ends weapon vibration and gives one final pulse. Pausing, leaving
the battle, switching away from the game or disconnecting the pad stops
vibration.

In Space, a local cockpit uses its selected guns. A kick already playing
finishes when you change them, within 0.6 seconds. Online Space launch
reports lack a shooter ID, so those reports cannot trigger vibration.
When a server shot identifies the weapon but omits the charge level,
Eternal uses the weapon's base recoil settings.

Eternal interprets the following ODF fields with either the `Light` or
`Heavy` suffix. The units, fade and hold rules below describe Eternal's
implementation. We haven't verified them against the original game.
Strengths run from 0 to 1 and times are in seconds.

- `RecoilStrength`, `RecoilDelay` and `RecoilLength` set the pulse. `RecoilDecay`
  fades it linearly at the end of the pulse. A length of zero stays silent.
  Shorter nonzero pulses get 65 milliseconds so the controller can respond.
  The 0.6 second limit, including the delay, takes priority. The fade ends
  with the pulse even when this limit cuts it short.
- `ChargeDelay`, `ChargeRate` (strength per second) and `MaxChargeStrength`
  control the buildup. A maximum alone ramps up to full charge. A rate alone
  ramps up to 1. With neither, that motor stays silent during charging.
  `TimeAtMaxCharge` has no suffix and limits how long each motor holds its
  maximum. Without it, the hold lasts until charging ends.

Thanks to lxngered for calling attention to controller feedback.

## Flydigi controllers on Windows

For a Vader 5 Pro or Apex 5, select **PC (XInput)** mode and connect the controller by USB or
its wireless receiver. With the game window in focus, press **A** or move the D-pad. The game
can use the working controller even when Windows lists another, silent interface first.

If the game needs to read the controller through XInput directly, **Options > Controller Options**
shows **XINPUT** after its name. Some receivers identify themselves as a generic Xbox controller.
The same controls work in the menus and in both games. To switch pads, disconnect the one in use
and press a button on the other.

## Xbox and PlayStation controllers on macOS

Connect the pad, click the game window and press the D-pad. In **Options >
Controller Options**, **GAME CONTROLLER** means the game reads Apple's extended
gamepad profile. **IOKIT** means it reads a HID device through gilrs. The first
pad to respond takes control. Disconnect it to switch pads. When Steam Input
sets a device filter, the game uses IOKit to respect that filter.

If the pad does nothing, try connecting it after launch and reconnecting it
once. Note which label appears before and after a press. Include the build,
macOS version, controller model, USB or Bluetooth connection and whether menus
and battles both fail. The in-game bug report includes controller detection,
mapping, focus and whether button and stick input reached the player. You can
also share just the lines starting with `Controller ` in
`~/Library/Logs/Battlefront Eternal/client.log`.

## Nintendo Switch Pro Controller and platform notes

Buttons follow physical position on every platform, and the interface shows Nintendo glyphs (`B`, `A`, `Y`, `X`, `L`, `R`, `ZL`, `ZR`, `−`, `+`):

- **Linux (`hid-nintendo` USB and Bluetooth):** positional mapping with digital `ZL`/`ZR` triggers and kernel `evdev` force-feedback rumble. When Steam Input manages the controller, Battlefront Eternal honours `SDL_GAMECONTROLLER_IGNORE_DEVICES` and reads Steam's virtual pad instead so inputs are never doubled.
- **Windows (`Windows.Gaming.Input` / `RawGameController`):** positional mapping with Nintendo glyphs; direct `RawGameController` force feedback is not exposed by `gilrs`, so rumble on Windows Switch Pro uses Steam Input's virtual Xbox pad.
- **macOS:** positional mapping with Nintendo glyphs. The game does not provide vibration on macOS.

Players with existing custom button rebinds in `controller-settings.json` keep their saved physical-button-to-action assignments automatically on upgrade; untouched defaults adopt the updated 2005 on-foot layout (`X / □ / Y` Reload, `RB / R1 / R` Next primary, `LB / L1 / L` Next secondary).

## Tried so far

The controller support has been played with virtual Xbox and Nintendo Switch Pro controllers on Linux (`uinput`, including kernel `EV_FF` rumble verification): the menus in both themes, both games' spawn screens and battles on foot, in vehicles and in starfighters, and the controller options and button layout pages. Real physical controllers on Linux, Windows, macOS and the Steam Deck have not been tried yet; reports of how yours behaves are welcome ([how to report](../CONTRIBUTING.md)). The settings are saved in `controller-settings.json` beside the player's other settings, only once one changes ([desktop app](desktop.md#controllers)).

## Touch screens

The new touch controls for Windows and Linux are off by default and untested on physical touch screens.
To try them, set the environment variable `BFE_TOUCH_CONTROLS=1` before starting the game.
In Steam on Linux, put `BFE_TOUCH_CONTROLS=1 %command%` in Launch Options. On Windows, run
`$env:BFE_TOUCH_CONTROLS = "1"` in PowerShell and start the game from that window.

Touching the screen in battle releases the mouse and shows the controls. Some pens and trackpads can
do this too. Press a movement key, click, scroll or use a controller to switch back. Moving the mouse
alone keeps the controls on screen. Taking a screenshot keeps them too.

- Put your thumb on the lower left of the screen to move or drive. Push lightly to walk. In a
  starfighter, move up or down for throttle and left or right to roll.
- Drag elsewhere to look around or steer a starfighter. Mouse sensitivity and invert settings apply.
  You can drag while holding FIRE to aim and shoot with one thumb.
- The action buttons change with your seat. On foot you can fire, jump, crouch, reload, use, zoom
  and switch weapons. The 2005 game also has buttons for sprinting, blocking and flight moves.
- Tap PAUSE near the top right to open the pause menu. When watching a battle you only get PAUSE.
- Use one finger to point and tap on the spawn screen, pause menu and its options. Lift your fingers
  and tap again after a menu opens.

On X11, the first touch after mouse or keyboard play may only show the controls. Try a second tap.

The main menu, server list and other screens outside a battle do not support touch. There are no
buttons for the map, scoreboard, chat, squad commands or 2005 hero offers. Touch has no aim assist.
The buttons have fixed positions, sizes and actions. They can cover parts of the HUD, and some
labels are in English. These controls are unavailable on macOS.

If touch does not work, please report your operating system, desktop (X11 or Wayland on Linux)
and screen model.
