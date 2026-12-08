# Weapon roles (#688)

Every weapon has one job. A new weapon fills a role that's thin here, never another blast
of a different size. Numbers in the role pass were checked with `cargo xtask
balance-report` (AI self-play, `target/balance/report.md`); the AI's taste biases them.

| Role | What it's for | Weapons |
| --- | --- | --- |
| **Blast** | the everyday shot: damage and a throw | bazooka (wind skill, free), grenade (bounces, free, 42 / 44 px), cluster bomb, turnip bomb, thunder grenade (power), lava bomb |
| **Precision** | a sure hit, softly | homing missile (38, locks on), railgun (pierces a line), longbow, handgun (six taps), shotgun (two slugs) |
| **Burst** | many small hits that nudge | minigun, SMG |
| **Stick / trap** | stays where it lands | sticky bomb (58 but 36 px), mine, proximity charge, landmine cluster, mine strike |
| **Displace** | moves moles, not health | baseball bat, uppercut, nudge, flame fist, earthquake in a can |
| **Deny** | makes ground costly | napalm strike, flamethrower, acid flask, freeze ray, lightning rod |
| **Dig / build** | changes the map | drill, pneumatic drill, blowtorch, mortar (digs through cover), girder, bridge kit |
| **Mobility** | gets a mole somewhere, at a cost | grappling rope (5 a match, 3 in pro, craftable), teleport (1), jetpack, parachute, bungee, low gravity |
| **Strike** | from the sky, by shape | air strike (a stick of bombs), carpet bomb (rolls), napalm (a burning line), mine strike (seeds a field), brick strike (light, drifts), anvil (one heavy drop) |
| **Chaos** | changes the whole match | doomsday, nuclear test, meteor shower, tsunami, super mole, self-destruct |
| **Support** | not a shot | health boost, team shield, crate spy, pass turn, vehicle call-ins |

## What the AI does with it

The AI pays an ammo cost for limited weapons (`tt_ai::search::ammo_cost`: 6 HP plus 12
shared over the rounds left), so it saves scarce weapons for the shot that needs them.
It aims hitscan straight at each enemy and locks homing shots on. It still doesn't
walk up to melee, plant charges and run, or build, so those read as never picked in the
report: an AI gap (#535, #508), not proof they're weak.
