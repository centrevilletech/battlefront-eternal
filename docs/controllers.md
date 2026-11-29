# Controller layouts (default)

Battlefront Eternal reads Xbox, PlayStation (DualShock 4, DualSense), Switch Pro and most other USB and
Bluetooth pads, and the Steam Deck's own controls. Buttons are named by their position, so the same
place does the same thing on every pad: the bottom face button is A on Xbox, × on PlayStation and B on
Switch. The defaults follow each game's own console controls. Every button can be changed in
**Options > Controller Options > Button Layout**, per game and per seat; the stick dead zone, look
sensitivity, response curve and acceleration, invert look, vibration and aim assist are on the same page.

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
                 LB  next primary / saber block        RB  next secondary / switch position

        Back  map (hold: scoreboard)            Start  pause
                                                        Y  use / enter vehicle
   Left stick  move, click to sprint              X  target        B  crouch (running: roll)
                                                        A  jump
        D-pad  up squad order, down reload,       Right stick  look, click to zoom
               left accept hero, right decline
```

| Button | On foot | Hero | Vehicle | Starfighter | Turret |
| --- | --- | --- | --- | --- | --- |
| A / × / B | Jump (jet pack: twice) | Jump (Force jump: twice) | Brake | Take off / land | |
| B / ○ / A | Crouch; while running: roll | Crouch; while running: roll | | Evasive manoeuvre | |
| X / □ / Y | Target an enemy | Target | Target | Lock on / switch targets | Target |
| Y / △ / X | Use / enter | Use / enter | Leave | Leave | Leave |
| LB / L1 / L | Next primary weapon | Saber block | | Loop | |
| RB / R1 / R | Next secondary weapon | Next Force power | Switch position | Switch position | Switch position |
| LS (click) | Sprint | Sprint | Boost | Zoom | Zoom |
| RS (click) | Zoom | Zoom | Zoom | Thrusters (boost) | Zoom |
| D-pad up | Squad order | | Squad order | Squad order | |
| D-pad down | Reload | | | | |
| D-pad left / right | Accept / decline a hero offer | same | same | same | same |

## Feel

| Setting | Default | Range |
| --- | --- | --- |
| Stick dead zone | 18% | 0 to 50% |
| Look sensitivity | 100% | 20 to 220% |
| Look response curve | 2.0 (small pushes aim finely, a full push turns at full speed) | 1.0 (linear) to 3.0 |
| Look acceleration | 40% faster after holding the stick fully over for 0.4 s | 0 to 100% |
| Invert look | Off | |
| Vibration | On (Linux and Windows) | |
| Aim assist | On: in Instant Action the reticle slows over a visible enemy, gently follows it while you move and bends a shot slightly toward it; online only the slowdown, and only on servers that allow it | |

The menus work with the pad too: the D-pad moves, A selects, B goes back, the right stick moves a pointer
for anything else, and text boxes take letters from the D-pad.

## Tried so far

The controller support has been played with a virtual Xbox controller on Linux: the menus, both games' spawn
screens and battles on foot, in vehicles and in starfighters, and the button layout pages. Real controllers on
Windows, macOS and the Steam Deck have not been tried yet; reports of how yours behaves are welcome
([how to report](../CONTRIBUTING.md)). The settings are saved in `controller-settings.json` beside the player's
other settings, only once one changes ([desktop app](desktop.md#controllers)).
