# Light reference

Values for lights, skies, screens and signs in the units that the renderer takes, with where they come from (DECISIONS.md #140).
Everything here was read in the linked source on 2026-12-26, unless a row is marked. **What a row says about itself:**

- *Measured* or *rule*: a measurement, a regulation or a data sheet.
- *Overview*: an encyclopedia or a guide that collects values of others. Good to a factor of about 2.
- *Not confirmed*: no open source was found or could be read. Do not build on it.

## How to use it

| Quantity | Unit | Where it goes |
|---|---|---|
| Illuminance: light that arrives on a surface | lux | `DirectionalLight::illuminance` |
| Luminous flux: all light of a lamp | lumens | `PointLight::lumens`, `SpotLight::lumens` |
| Luminance: how bright a surface looks | nits (cd/m²) | `Sky`, `MaterialDesc::emissive` |
| Color of light | kelvins | `LinearRgba::black_body`, `LinearRgba::daylight` |

**From one to the other**

- A lamp that shines in all directions has `lumens / (4 * pi)` candela. At `d` metres that is `candela / d²` lux on a surface that faces it, times the cosine of the angle for one that does not.
- `SpotLight::lumens` is the flux of a *point* light that is as bright as the middle of the cone. A lamp that sends all of its light evenly into one half of space takes twice the lumens of its data sheet.
- A matte surface that reflects the part `r` shows `r * lux / pi` nits. A gray card has `r = 0.18`.
- An even sky of `L` nits gives `pi * L` lux to the ground.
- A surface that glows with `L` nits has `L * area` candela to the front. Emissive surfaces light nothing yet; put a light next to them.

**EV100.** For lux it is what an incident light meter shows, `log2(lux / 2.5)`, for nits what a spot meter shows, `log2(nits * 8)`. The constants are conventions: C = 250 and K = 12.5, and makers of meters differ
([Light meter](https://en.wikipedia.org/wiki/Light_meter#Calibration_constants)). With an exposure of the first kind a gray card comes out at 0.12 of white; for 0.18 take 0.6 less. That is the start for `Exposure::Ev100` or for an artist, not a law: a night that looks
like one is exposed darker than the meter says.

[Exposure value](https://en.wikipedia.org/wiki/Exposure_value#Tabulated_exposure_values) has a table of whole scenes after the ANSI guides, to compare: full sunlight 15, heavy overcast 12, bright streets 8, home interiors 5 to 7, full moon -3 to -2. Its values for lit streets and rooms are higher than what follows from the lux here, because people light
and photograph what is near the lamps.

## Natural light

Illuminance on the ground, in lux.

| | Range | EV100 | Source |
|---|---:|---:|---|
| Sun at noon, facing it | 32,000 to 100,000, up to 120,000 | 13.6 to 15.6 | Overview: [Lux](https://en.wikipedia.org/wiki/Lux#Illuminance), [Daylight](https://en.wikipedia.org/wiki/Daylight#Intensity_in_different_conditions) |
| Shade under a clear blue sky, noon | 20,000 | 13.0 | Overview: [Daylight](https://en.wikipedia.org/wiki/Daylight#Intensity_in_different_conditions) |
| Overcast, noon | 1,000 to 2,000 | 8.6 to 9.6 | Overview: [Daylight](https://en.wikipedia.org/wiki/Daylight#Intensity_in_different_conditions) |
| Very dark overcast day | 100 to 200 | 5.3 to 6.3 | Overview: [Lux](https://en.wikipedia.org/wiki/Lux#Illuminance), [Daylight](https://en.wikipedia.org/wiki/Daylight#Intensity_in_different_conditions) |
| Sunrise or sunset, clear | 400 | 7.3 | Overview: [Lux](https://en.wikipedia.org/wiki/Lux#Illuminance) |
| End of civil twilight, clear | 3.4 | 0.4 | Overview: [Lux](https://en.wikipedia.org/wiki/Lux#Illuminance) |
| Full moon, temperate latitudes | 0.05 to 0.1 | -5.6 to -4.6 | Measured: [Kyba, Mohar and Posch 2017](https://doi.org/10.1093/astrogeo/atx025), read in the [copy of the GFZ](https://gfzpublic.gfz-potsdam.de/pubman/item/item_2022891_5/component/file_2029888/2022891.pdf) |
| Full moon, the most there is | 0.32 | -3.0 | The same: a near Moon in the zenith |
| Clear night without a moon | 0.002 | -10.3 | Overview: [Lux](https://en.wikipedia.org/wiki/Lux#Illuminance) |
| Overcast night without a moon | 0.0001 | -14.6 | Overview: [Lux](https://en.wikipedia.org/wiki/Lux#Illuminance) |

Overcast skies are a warning about such tables: the ANSI value of 12 for heavy overcast would be about 10,000 lux, ten times the row above.

Luminance, in nits.

| | Range | EV100 | Source |
|---|---:|---:|---|
| Clear sky by day | 3,000 to 10,000 | 14.6 to 16.3 | Overview: [Orders of magnitude (luminance)](https://en.wikipedia.org/wiki/Orders_of_magnitude_(luminance)) |
| Cloudy sky at noon | 1,000 to 2,000 | 13.0 to 14.0 | The same |
| The Moon's surface | 2,500 | 14.3 | The same |
| The Sun's disk at noon | 1,600,000,000 | 33.6 | The same. `Rgba16Float` cannot show it; give the disk less |
| Night sky | 0.0004 to 0.001 | -8.3 to -7.0 | The same |
| Night sky over a city | | | *Not confirmed* |

## Places with lamps

Illuminance where people work or walk, in lux.

| | Range | EV100 | Source |
|---|---:|---:|---|
| Paths and residential streets, mean over the ground | 2 to 15, in classes of 2, 3, 5, 7.5, 10 and 15 | -0.3 to 2.6 | Rule: EN 13201-2:2015, classes P1 to P6, as given by [Performance in Lighting](https://www.performanceinlighting.com/ww/en/en-13201-2-2015) |
| Living room | 50 | 4.3 | Overview: [Lux](https://en.wikipedia.org/wiki/Lux#Illuminance), a study of Australian homes, 1998 |
| Corridors where people walk | 20 | 3.0 | Rule: [HSE, HSG38](https://www.hse.gov.uk/pubns/priced/hsg38.pdf), mean, for safety alone |
| Corridors of office buildings | 80 | 5.0 | Overview: [Lux](https://en.wikipedia.org/wiki/Lux#Illuminance) |
| Kitchens, work without fine detail | 100 | 5.3 | Rule: [HSE, HSG38](https://www.hse.gov.uk/pubns/priced/hsg38.pdf), mean |
| Offices | 200 to 500 | 6.3 to 7.6 | Rule: 200 at least in [HSE, HSG38](https://www.hse.gov.uk/pubns/priced/hsg38.pdf), 500 for drawing; overview: 320 to 500 in [Lux](https://en.wikipedia.org/wiki/Lux#Illuminance) |
| Railway platforms | 150 | 5.9 | Overview: [Lux](https://en.wikipedia.org/wiki/Lux#Illuminance) |
| Shops, stadiums, operating theatres | | | *Not confirmed* |

## Lamps

Luminous flux in lumens. A lamp has no EV of its own; the column says what a meter shows at 2 m from a lamp that shines in all directions.

| | Lumens | EV100 at 2 m | Kelvins | Source |
|---|---:|---:|---:|---|
| Candle | about 12 (1 cd) | -3.3 | 1,850 | Overview: [Candela](https://en.wikipedia.org/wiki/Candela), [Color temperature](https://en.wikipedia.org/wiki/Color_temperature) |
| LED bulb "15 W" | 136 | 0.1 | 2,700 to 3,000 | Rule: least flux to claim that wattage, [EU 2019/2015, annex V](https://www.legislation.gov.uk/eur/2019/2015/annex/V); kelvins: overview, [Color temperature](https://en.wikipedia.org/wiki/Color_temperature) |
| "25 W" | 249 | 1.0 | | The same |
| "40 W" | 470 | 1.9 | | The same |
| "60 W" | 806 | 2.7 | | The same |
| "75 W" | 1,055 | 3.1 | | The same |
| "100 W" | 1,521 | 3.6 | | The same |
| Halogen lamp H7 of a car, 12 V | 1,500 ± 10%, before the reflector | 3.6 | | Rule: [UN Regulation 37](https://digitallibrary.un.org/record/559976), sheet H7/3 |
| Street luminaire, LED, 47 W | 6,960 ± 7%, downwards | 6.8, below it | 4,000 | Data sheet: [Signify BGP292](https://www.signify.com/api/assets/v1/file/Signify/content/910925867778_EU.en_AA.PROF.FP/Localized_commercial_leaflet_910925867778_en_AA.pdf) |
| Torches, floodlights, headlights behind the glass | | | | *Not confirmed* |

**More temperatures**, all from the overview [Color temperature](https://en.wikipedia.org/wiki/Color_temperature): match 1,700; incandescent bulb 2,400 to 2,550; studio lamp 3,200; the Sun and flash 5,500 to 6,000; overcast 6,500; clear blue sky 15,000 to 27,000. Use `black_body` up to about 5,000 and
`daylight` for the Sun, the sky and lamps that are made like it. The Moon's temperature is *not confirmed*; the scene of the street has it white.

## What glows

Luminance in nits.

| | Range | EV100 | Source |
|---|---:|---:|---|
| Candle flame | about 10,000 on average, 16,000 at its brightest | 16.3 to 17.0 | Measured: [Jan Hollan](https://amper.ped.muni.cz/jenik/letters/radiometry/msg00023.html), 2006 |
| Frosted bulb | 130,000 | 20.0 | Overview: [Orders of magnitude (luminance)](https://en.wikipedia.org/wiki/Orders_of_magnitude_(luminance)) |
| Monitor | 80 (white of sRGB) to 250 | 9.3 to 11.0 | The same |
| Phone | 1,000, outdoors up to 2,000 in a part of the screen, at least 1 | 3.0 to 14.0 | Data sheet: [Apple, iPhone 16 Pro](https://support.apple.com/en-us/121031) |
| HDR monitor | 400 to 1,400 at the peak, by class | 11.6 to 13.5 | *Not confirmed*: VESA's [DisplayHDR](https://displayhdr.org/performance-criteria-cts1-1/) was only seen in a search, the site did not answer |
| Lit sign at night, recommended limit | 20 in dark places, 40, 80, 160 in city centres | 7.3 to 10.3 | Rule: [DarkSky, guidance for message centers](https://darksky.org/app/uploads/2019/10/EMC-Guidelines-IDA2019-1.1.pdf), table 1 |
| Digital billboard at night, limit of a city | 450 | 11.8 | Rule: [Philadelphia, code bulletin A-1601](https://www.phila.gov/media/20190306154813/Code-Bulletin-No.-A-1601-Inspection-Report-Requirements-for-Digital-Signage.pdf) |
| Digital billboard by day | 5,000 and more; limit 6,500 | 15.3 to 15.7 | The two rows before |
| Floodlit buildings | 2 | 4.0 | Overview: [Orders of magnitude (luminance)](https://en.wikipedia.org/wiki/Orders_of_magnitude_(luminance)) |
| Neon tubes, traffic lights | | | *Not confirmed* |

## Four scenes

`pass_images --only reference` draws them, and the keys 2 to 5 of the [example with a window](../examples/README.md) show them. In each lies a gray card. `tests/reference.rs` compares it, in nits in the linear capture, with this table,
and to 1% with the whole material model, whose highlight adds 14% by the candle and 6 to 8% elsewhere.

| | Light | On the card | Gray card | EV100 |
|---|---|---:|---:|---:|
| By a candle | 1 cd at 0.5 m, cosine 0.6, 1,850 K | 1 / 0.5² · 0.6 = 2.4 lux | 0.138 nits | -0.1 |
| In a room | 1,521 lm at 1.5 m above, 3,000 K, and 10 lux from the walls | 1,521 / 4π / 1.5² + 10 = 63.8 lux | 3.66 nits | 4.7 |
| In a street at night | 6,960 lm downwards, 8 m high and 6 m aside, 4,000 K, a full moon of 0.1 lux | 6,960 / 2π / 10² · 0.8 + 0.08 = 8.9 lux | 0.51 nits | 1.8 |
| At noon | 100,000 lux at a sine of 0.8, 5,500 K, and 20,000 from the sky, 15,000 K | 80,000 + 20,000 = 100,000 lux | 5,730 nits | 15.3 |

**What is made up in them:** the light of the walls is an even ambient light, because light does not bounce yet. The 10 lux are a guess. Lamps cast no shadows until M5. The street lamp shines evenly into its cone; a real one sends more light along the street. Flame, candle and sign are boxes that glow.
