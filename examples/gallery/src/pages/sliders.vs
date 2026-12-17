// Sliders, a knob, steppers, a range slider and a star rating: values
// dragged, stepped and typed in with the keys.

import gallery::Route
import kit::{Page, Sample, Readout, Labelled, one_place, percent}

export component SlidersPage {
    state volume: F32 = 0.4
    state rating: F32 = 3.0
    state balance: F32 = 0.0
    state level: F32 = 0.65
    state warmth: F32 = 0.5
    state gain: F32 = 0.3
    state guests: F64 = 2.0
    state hour: F64 = 9.0
    state price = ValueRange { low: 20.0, high: 80.0 }
    state stars: U32 = 3

    view {
        Page {
            page: sliders
            Sample {
                title: "Continuous"
                caption: "Slider binds value both ways over min..max. Drag the thumb, click the track, or focus it and use the arrow keys, Page Up and Page Down, Home and End."
                Row {
                    width: fill
                    gap: 12dp
                    align: center
                    Text("Volume") { width: 72dp }
                    Slider { width: fill; semantics.label: "Volume"; bind value <=> volume }
                    Readout { label: "value"; value: percent(volume as F64) }
                }
            }
            Sample {
                title: "Stepped, with marks"
                caption: "step snaps the value to a grid and marks: true draws a tick at each step. A touch slider gives a light haptic at each step."
                Row {
                    width: fill
                    gap: 12dp
                    align: center
                    Text("Rating") { width: 72dp }
                    Slider {
                        width: fill
                        min: 1.0
                        max: 5.0
                        step: 1.0
                        marks: true
                        semantics.label: "Rating"
                        bind value <=> rating
                    }
                    Readout { label: "stars"; value: one_place(rating as F64) }
                }
            }
            Sample {
                title: "From an origin"
                caption: "origin fills from a value of its own rather than from min, and a double click goes back to it. tint colors the fill."
                Row {
                    width: fill
                    gap: 12dp
                    align: center
                    Text("Balance") { width: 72dp }
                    Slider {
                        width: fill
                        min: -1.0
                        max: 1.0
                        origin: 0.0
                        tint: #e8590c
                        semantics.label: "Balance"
                        bind value <=> balance
                    }
                    Readout { label: "value"; value: one_place(balance as F64) }
                }
            }
            Sample {
                title: "Vertical and knobs"
                caption: "axis: Axis::column stands a slider up, growing upward. A Knob is a slider drawn as a dial: drag up or right to turn it."
                Row {
                    gap: 28dp
                    align: end
                    Labelled {
                        label: "Level"
                        Slider {
                            axis: column
                            height: 120dp
                            semantics.label: "Level"
                            bind value <=> level
                        }
                    }
                    Labelled {
                        label: "Warmth"
                        Slider {
                            axis: column
                            height: 120dp
                            tint: #f08c00
                            semantics.label: "Warmth"
                            bind value <=> warmth
                        }
                    }
                    Labelled {
                        label: "Gain"
                        Knob { width: 56dp; height: 56dp; semantics.label: "Gain"; bind value <=> gain }
                    }
                    Column {
                        gap: 6dp
                        Readout { label: "level"; value: percent(level as F64) }
                        Readout { label: "warmth"; value: percent(warmth as F64) }
                        Readout { label: "gain"; value: percent(gain as F64) }
                    }
                }
            }
            Sample {
                title: "Steppers"
                caption: "A Stepper steps a number between bounds: hold a half to repeat, faster after eight steps. wrap goes round from one end to the other."
                Wrap {
                    gap: 24dp
                    row_gap: 24dp
                    align: center
                    Labelled {
                        label: "Guests (1 to 8)"
                        Stepper {
                            min: Some(1.0)
                            max: Some(8.0)
                            label: "Guests"
                            bind value <=> guests
                        }
                    }
                    Labelled {
                        label: "Hour (wraps)"
                        Stepper {
                            min: Some(0.0)
                            max: Some(23.0)
                            wrap: true
                            tint: theme.colors.primary
                            label: "Hour"
                            bind value <=> hour
                        }
                    }
                    Readout { label: "guests"; value: "{guests as I64}" }
                    Readout { label: "hour"; value: "{hour as I64}:00" }
                }
            }
            Sample {
                title: "Range slider"
                caption: "RangeSlider binds a ValueRange both ways: two thumbs on one track that never pass each other and stay min_gap apart. A press on the track carries the nearer thumb; each thumb is a Tab stop of its own for the arrow keys."
                RangeSlider {
                    width: fill
                    label: "Price"
                    min: 0.0
                    max: 100.0
                    step: 5.0
                    min_gap: 10.0
                    marks: true
                    thumb_labels: ["Lowest", "Highest"]
                    bind value <=> price
                }
                Readout { label: "price"; value: "${price.low as I64} to ${price.high as I64}" }
            }
            Sample {
                title: "Rating"
                caption: "Rating binds a score out of max stars: a press on a star scores it, and with clearable a press on the score clears it. It is one slider to a screen reader; the arrow keys step it, Home and End go to none and to all. read_only only shows a score."
                Row {
                    gap: 16dp
                    align: center
                    Rating { label: "Your rating"; clearable: true; bind value <=> stars }
                    Readout { label: "stars"; value: "{stars} of 5" }
                    Rating { label: "Average"; value: 4; read_only: true; tint: theme.colors.primary }
                }
            }
        }
    }
}
