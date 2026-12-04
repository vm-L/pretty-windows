//! Pure Direct2D vector glyphs for the connected-device battery panel.
//!
//! 15 distinct device silhouettes crafted with 1.25-1.4px rounded strokes & accents
//! aligned with the Windows 11 Liquid Glass design system.

use super::super::devices::DeviceKind;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DCRenderTarget, ID2D1Factory1, ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_ARC_SEGMENT,
    D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_ELLIPSE, D2D1_ROUNDED_RECT,
    D2D1_SWEEP_DIRECTION_CLOCKWISE,
};

/// Draws a crisp 16-DIP-equivalent pure vector glyph for the given `DeviceKind`.
pub(super) unsafe fn draw_device_kind_icon(
    d2d_factory: &ID2D1Factory1,
    rt: &ID2D1DCRenderTarget,
    kind: DeviceKind,
    cx: f32,
    cy: f32,
    s: f32,
    brush: &ID2D1SolidColorBrush,
    stroke: Option<&ID2D1StrokeStyle>,
) {
    let sw = 1.32 * s;
    match kind {
        DeviceKind::SystemBattery => {
            // Laptop display + deck base + subtle screen charge bar
            let screen = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 5.5 * s,
                    top: cy - 4.7 * s,
                    right: cx + 5.5 * s,
                    bottom: cy + 2.3 * s,
                },
                radiusX: 1.4 * s,
                radiusY: 1.4 * s,
            };
            rt.DrawRoundedRectangle(&screen, brush, sw, stroke);
            // Tiny battery indicator inside laptop display
            let inner_bat = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 2.3 * s,
                    top: cy - 2.2 * s,
                    right: cx + 2.1 * s,
                    bottom: cy - 0.1 * s,
                },
                radiusX: 0.7 * s,
                radiusY: 0.7 * s,
            };
            rt.FillRoundedRectangle(&inner_bat, brush);
            // Tapered laptop base deck
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 7.1 * s,
                    y: cy + 4.3 * s,
                },
                D2D_POINT_2F {
                    x: cx + 7.1 * s,
                    y: cy + 4.3 * s,
                },
                brush,
                1.55 * s,
                stroke,
            );
        }
        DeviceKind::Mouse => {
            // Sculpted wireless mouse body + left/right button seam + scroll wheel capsule
            let body = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 4.4 * s,
                    top: cy - 6.2 * s,
                    right: cx + 4.4 * s,
                    bottom: cy + 6.2 * s,
                },
                radiusX: 4.2 * s,
                radiusY: 4.3 * s,
            };
            rt.DrawRoundedRectangle(&body, brush, sw, stroke);
            // Button divider curve across upper third
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 4.1 * s,
                    y: cy - 1.3 * s,
                },
                D2D_POINT_2F {
                    x: cx + 4.1 * s,
                    y: cy - 1.3 * s,
                },
                brush,
                0.95 * s,
                stroke,
            );
            // Center vertical seam above scroll wheel
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx,
                    y: cy - 6.0 * s,
                },
                D2D_POINT_2F {
                    x: cx,
                    y: cy - 4.3 * s,
                },
                brush,
                0.95 * s,
                stroke,
            );
            // Solid scroll wheel pill
            let wheel = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 0.9 * s,
                    top: cy - 4.2 * s,
                    right: cx + 0.9 * s,
                    bottom: cy - 1.7 * s,
                },
                radiusX: 0.9 * s,
                radiusY: 0.9 * s,
            };
            rt.FillRoundedRectangle(&wheel, brush);
        }
        DeviceKind::Trackpad => {
            // Wide glass trackpad slab + bottom click zone divider + touch dot
            let pad = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 6.2 * s,
                    top: cy - 4.8 * s,
                    right: cx + 6.2 * s,
                    bottom: cy + 4.8 * s,
                },
                radiusX: 1.8 * s,
                radiusY: 1.8 * s,
            };
            rt.DrawRoundedRectangle(&pad, brush, sw, stroke);
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 5.9 * s,
                    y: cy + 2.0 * s,
                },
                D2D_POINT_2F {
                    x: cx + 5.9 * s,
                    y: cy + 2.0 * s,
                },
                brush,
                0.95 * s,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx,
                    y: cy + 2.0 * s,
                },
                D2D_POINT_2F {
                    x: cx,
                    y: cy + 4.6 * s,
                },
                brush,
                0.95 * s,
                stroke,
            );
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: cx,
                        y: cy - 1.3 * s,
                    },
                    radiusX: 1.15 * s,
                    radiusY: 1.15 * s,
                },
                brush,
            );
        }
        DeviceKind::Keyboard => {
            // Compact mechanical keyboard chassis + 2 keycap rows + spacebar
            let frame = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 7.0 * s,
                    top: cy - 4.6 * s,
                    right: cx + 7.0 * s,
                    bottom: cy + 4.6 * s,
                },
                radiusX: 1.8 * s,
                radiusY: 1.8 * s,
            };
            rt.DrawRoundedRectangle(&frame, brush, sw, stroke);
            // Row 1 keys
            for dx in [-4.5f32, -2.25, 0.0, 2.25, 4.5] {
                let k = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx + (dx - 0.65) * s,
                        top: cy - 2.6 * s,
                        right: cx + (dx + 0.65) * s,
                        bottom: cy - 1.3 * s,
                    },
                    radiusX: 0.35 * s,
                    radiusY: 0.35 * s,
                };
                rt.FillRoundedRectangle(&k, brush);
            }
            // Row 2 keys
            for dx in [-3.8f32, -1.25, 1.25, 3.8] {
                let k = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx + (dx - 0.7) * s,
                        top: cy - 0.4 * s,
                        right: cx + (dx + 0.7) * s,
                        bottom: cy + 0.85 * s,
                    },
                    radiusX: 0.35 * s,
                    radiusY: 0.35 * s,
                };
                rt.FillRoundedRectangle(&k, brush);
            }
            // Spacebar row
            let space = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 3.6 * s,
                    top: cy + 1.8 * s,
                    right: cx + 3.6 * s,
                    bottom: cy + 2.95 * s,
                },
                radiusX: 0.55 * s,
                radiusY: 0.55 * s,
            };
            rt.FillRoundedRectangle(&space, brush);
        }
        DeviceKind::Gamepad => {
            // Sculpted dual-grip gamepad contour (unmistakably distinct from keyboard!)
            if let Ok(geo) = d2d_factory.CreatePathGeometry() {
                if let Ok(sink) = geo.Open() {
                    sink.BeginFigure(
                        D2D_POINT_2F {
                            x: cx - 3.4 * s,
                            y: cy - 4.1 * s,
                        },
                        D2D1_FIGURE_BEGIN_HOLLOW,
                    );
                    // Top bridge
                    sink.AddLine(D2D_POINT_2F {
                        x: cx + 3.4 * s,
                        y: cy - 4.1 * s,
                    });
                    // Right shoulder curving down into right grip
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: D2D_POINT_2F {
                            x: cx + 6.4 * s,
                            y: cy - 4.1 * s,
                        },
                        point2: D2D_POINT_2F {
                            x: cx + 7.6 * s,
                            y: cy + 0.6 * s,
                        },
                        point3: D2D_POINT_2F {
                            x: cx + 6.7 * s,
                            y: cy + 4.1 * s,
                        },
                    });
                    // Bottom of right grip into center arch
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: D2D_POINT_2F {
                            x: cx + 6.1 * s,
                            y: cy + 5.7 * s,
                        },
                        point2: D2D_POINT_2F {
                            x: cx + 4.1 * s,
                            y: cy + 5.3 * s,
                        },
                        point3: D2D_POINT_2F {
                            x: cx + 2.7 * s,
                            y: cy + 2.5 * s,
                        },
                    });
                    // Center lower bridge
                    sink.AddLine(D2D_POINT_2F {
                        x: cx - 2.7 * s,
                        y: cy + 2.5 * s,
                    });
                    // Center arch to bottom of left grip
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: D2D_POINT_2F {
                            x: cx - 4.1 * s,
                            y: cy + 5.3 * s,
                        },
                        point2: D2D_POINT_2F {
                            x: cx - 6.1 * s,
                            y: cy + 5.7 * s,
                        },
                        point3: D2D_POINT_2F {
                            x: cx - 6.7 * s,
                            y: cy + 4.1 * s,
                        },
                    });
                    // Left grip back up to left shoulder
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: D2D_POINT_2F {
                            x: cx - 7.6 * s,
                            y: cy + 0.6 * s,
                        },
                        point2: D2D_POINT_2F {
                            x: cx - 6.4 * s,
                            y: cy - 4.1 * s,
                        },
                        point3: D2D_POINT_2F {
                            x: cx - 3.4 * s,
                            y: cy - 4.1 * s,
                        },
                    });
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    let _ = sink.Close();
                    rt.DrawGeometry(&geo, brush, sw, stroke);
                }
            }
            // Crisp D-pad on left
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 4.6 * s,
                    y: cy - 0.6 * s,
                },
                D2D_POINT_2F {
                    x: cx - 2.0 * s,
                    y: cy - 0.6 * s,
                },
                brush,
                1.2 * s,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 3.3 * s,
                    y: cy - 1.9 * s,
                },
                D2D_POINT_2F {
                    x: cx - 3.3 * s,
                    y: cy + 0.7 * s,
                },
                brush,
                1.2 * s,
                stroke,
            );
            // 4-dot diamond ABXY cluster on right
            for (bx, by) in [
                (3.3 * s, -2.0 * s),
                (3.3 * s, 0.8 * s),
                (1.9 * s, -0.6 * s),
                (4.7 * s, -0.6 * s),
            ] {
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: cx + bx,
                            y: cy + by,
                        },
                        radiusX: 0.72 * s,
                        radiusY: 0.72 * s,
                    },
                    brush,
                );
            }
        }
        DeviceKind::Headset => {
            // Over-ear headband arch + sculpted twin earcups + subtle boom mic
            if let Ok(geo) = d2d_factory.CreatePathGeometry() {
                if let Ok(sink) = geo.Open() {
                    sink.BeginFigure(
                        D2D_POINT_2F {
                            x: cx - 5.5 * s,
                            y: cy + 0.6 * s,
                        },
                        D2D1_FIGURE_BEGIN_HOLLOW,
                    );
                    sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: D2D_POINT_2F {
                            x: cx + 5.5 * s,
                            y: cy + 0.6 * s,
                        },
                        size: D2D_SIZE_F {
                            width: 5.5 * s,
                            height: 5.6 * s,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: D2D1_ARC_SIZE_SMALL,
                    });
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    let _ = sink.Close();
                    rt.DrawGeometry(&geo, brush, sw, stroke);
                }
            }
            for side in [-1.0f32, 1.0] {
                let cup = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx + side * 4.5 * s - 1.65 * s,
                        top: cy - 0.4 * s,
                        right: cx + side * 4.5 * s + 1.65 * s,
                        bottom: cy + 4.4 * s,
                    },
                    radiusX: 1.45 * s,
                    radiusY: 1.45 * s,
                };
                rt.DrawRoundedRectangle(&cup, brush, sw, stroke);
            }
            // Subtle boom mic curving to chin center
            if let Ok(geo) = d2d_factory.CreatePathGeometry() {
                if let Ok(sink) = geo.Open() {
                    sink.BeginFigure(
                        D2D_POINT_2F {
                            x: cx + 4.4 * s,
                            y: cy + 4.4 * s,
                        },
                        D2D1_FIGURE_BEGIN_HOLLOW,
                    );
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: D2D_POINT_2F {
                            x: cx + 4.1 * s,
                            y: cy + 6.2 * s,
                        },
                        point2: D2D_POINT_2F {
                            x: cx + 2.4 * s,
                            y: cy + 6.3 * s,
                        },
                        point3: D2D_POINT_2F {
                            x: cx + 0.9 * s,
                            y: cy + 6.1 * s,
                        },
                    });
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    let _ = sink.Close();
                    rt.DrawGeometry(&geo, brush, 1.15 * s, stroke);
                }
            }
        }
        DeviceKind::Earbuds => {
            // Twin TWS earbuds with acoustic pods + stems
            for side in [-1.0f32, 1.0] {
                let ex = cx + side * 3.1 * s;
                let pod = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ex - 2.2 * s,
                        top: cy - 4.7 * s,
                        right: ex + 2.2 * s,
                        bottom: cy - 0.2 * s,
                    },
                    radiusX: 2.1 * s,
                    radiusY: 2.1 * s,
                };
                rt.DrawRoundedRectangle(&pod, brush, sw, stroke);
                // Acoustic vent dot
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: ex + side * 0.55 * s,
                            y: cy - 2.45 * s,
                        },
                        radiusX: 0.72 * s,
                        radiusY: 0.72 * s,
                    },
                    brush,
                );
                // Tapered stem
                rt.DrawLine(
                    D2D_POINT_2F {
                        x: ex - side * 0.85 * s,
                        y: cy - 0.1 * s,
                    },
                    D2D_POINT_2F {
                        x: ex - side * 0.85 * s,
                        y: cy + 5.1 * s,
                    },
                    brush,
                    1.45 * s,
                    stroke,
                );
            }
        }
        DeviceKind::Speaker => {
            // Hi-Fi cabinet + tweeter + dual-ring woofer
            let box_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 4.5 * s,
                    top: cy - 6.0 * s,
                    right: cx + 4.5 * s,
                    bottom: cy + 6.0 * s,
                },
                radiusX: 1.7 * s,
                radiusY: 1.7 * s,
            };
            rt.DrawRoundedRectangle(&box_rr, brush, sw, stroke);
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: cx,
                        y: cy - 3.0 * s,
                    },
                    radiusX: 1.05 * s,
                    radiusY: 1.05 * s,
                },
                brush,
            );
            rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: cx,
                        y: cy + 1.9 * s,
                    },
                    radiusX: 2.4 * s,
                    radiusY: 2.4 * s,
                },
                brush,
                1.2 * s,
                stroke,
            );
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: cx,
                        y: cy + 1.9 * s,
                    },
                    radiusX: 0.85 * s,
                    radiusY: 0.85 * s,
                },
                brush,
            );
        }
        DeviceKind::Microphone => {
            // Studio condenser microphone capsule + U-cradle + stand base
            let cap = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 2.3 * s,
                    top: cy - 6.0 * s,
                    right: cx + 2.3 * s,
                    bottom: cy + 0.8 * s,
                },
                radiusX: 2.2 * s,
                radiusY: 2.2 * s,
            };
            rt.DrawRoundedRectangle(&cap, brush, sw, stroke);
            // U-cradle arc around lower capsule
            if let Ok(geo) = d2d_factory.CreatePathGeometry() {
                if let Ok(sink) = geo.Open() {
                    sink.BeginFigure(
                        D2D_POINT_2F {
                            x: cx - 4.4 * s,
                            y: cy - 1.2 * s,
                        },
                        D2D1_FIGURE_BEGIN_HOLLOW,
                    );
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: D2D_POINT_2F {
                            x: cx - 4.4 * s,
                            y: cy + 4.0 * s,
                        },
                        point2: D2D_POINT_2F {
                            x: cx + 4.4 * s,
                            y: cy + 4.0 * s,
                        },
                        point3: D2D_POINT_2F {
                            x: cx + 4.4 * s,
                            y: cy - 1.2 * s,
                        },
                    });
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    let _ = sink.Close();
                    rt.DrawGeometry(&geo, brush, sw, stroke);
                }
            }
            // Stand stem + base
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx,
                    y: cy + 2.8 * s,
                },
                D2D_POINT_2F {
                    x: cx,
                    y: cy + 5.7 * s,
                },
                brush,
                sw,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 2.8 * s,
                    y: cy + 5.7 * s,
                },
                D2D_POINT_2F {
                    x: cx + 2.8 * s,
                    y: cy + 5.7 * s,
                },
                brush,
                sw,
                stroke,
            );
        }
        DeviceKind::Phone => {
            // Smartphone silhouette + top speaker island + bottom home bar
            let body = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 3.7 * s,
                    top: cy - 6.1 * s,
                    right: cx + 3.7 * s,
                    bottom: cy + 6.1 * s,
                },
                radiusX: 1.6 * s,
                radiusY: 1.6 * s,
            };
            rt.DrawRoundedRectangle(&body, brush, sw, stroke);
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 1.2 * s,
                    y: cy - 4.2 * s,
                },
                D2D_POINT_2F {
                    x: cx + 1.2 * s,
                    y: cy - 4.2 * s,
                },
                brush,
                1.1 * s,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 1.5 * s,
                    y: cy + 4.2 * s,
                },
                D2D_POINT_2F {
                    x: cx + 1.5 * s,
                    y: cy + 4.2 * s,
                },
                brush,
                1.15 * s,
                stroke,
            );
        }
        DeviceKind::Tablet => {
            // Landscape tablet frame + front camera dot
            let body = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 6.5 * s,
                    top: cy - 4.7 * s,
                    right: cx + 6.5 * s,
                    bottom: cy + 4.7 * s,
                },
                radiusX: 1.7 * s,
                radiusY: 1.7 * s,
            };
            rt.DrawRoundedRectangle(&body, brush, sw, stroke);
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: cx + 4.5 * s,
                        y: cy,
                    },
                    radiusX: 0.75 * s,
                    radiusY: 0.75 * s,
                },
                brush,
            );
        }
        DeviceKind::Watch => {
            // Smartwatch case + top/bottom strap lugs + clock hands + digital crown
            let case = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 3.6 * s,
                    top: cy - 3.8 * s,
                    right: cx + 3.6 * s,
                    bottom: cy + 3.8 * s,
                },
                radiusX: 1.8 * s,
                radiusY: 1.8 * s,
            };
            rt.DrawRoundedRectangle(&case, brush, sw, stroke);
            // Straps
            for side in [-1.0f32, 1.0] {
                rt.DrawLine(
                    D2D_POINT_2F {
                        x: cx - 1.9 * s,
                        y: cy + side * 3.8 * s,
                    },
                    D2D_POINT_2F {
                        x: cx - 1.6 * s,
                        y: cy + side * 6.0 * s,
                    },
                    brush,
                    1.2 * s,
                    stroke,
                );
                rt.DrawLine(
                    D2D_POINT_2F {
                        x: cx + 1.9 * s,
                        y: cy + side * 3.8 * s,
                    },
                    D2D_POINT_2F {
                        x: cx + 1.6 * s,
                        y: cy + side * 6.0 * s,
                    },
                    brush,
                    1.2 * s,
                    stroke,
                );
            }
            // Clock hands
            rt.DrawLine(
                D2D_POINT_2F { x: cx, y: cy - 1.8 * s },
                D2D_POINT_2F { x: cx, y: cy },
                brush,
                1.15 * s,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F { x: cx, y: cy },
                D2D_POINT_2F {
                    x: cx + 1.5 * s,
                    y: cy + 0.9 * s,
                },
                brush,
                1.15 * s,
                stroke,
            );
            // Side crown nub
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx + 4.4 * s,
                    y: cy - 1.2 * s,
                },
                D2D_POINT_2F {
                    x: cx + 4.4 * s,
                    y: cy + 0.8 * s,
                },
                brush,
                1.25 * s,
                stroke,
            );
        }
        DeviceKind::Stylus => {
            // Precision angled stylus with tapered nib & collar ring
            if let Ok(geo) = d2d_factory.CreatePathGeometry() {
                if let Ok(sink) = geo.Open() {
                    sink.BeginFigure(
                        D2D_POINT_2F {
                            x: cx - 5.4 * s,
                            y: cy + 5.4 * s,
                        },
                        D2D1_FIGURE_BEGIN_HOLLOW,
                    );
                    sink.AddLine(D2D_POINT_2F {
                        x: cx - 4.0 * s,
                        y: cy + 2.0 * s,
                    });
                    sink.AddLine(D2D_POINT_2F {
                        x: cx + 3.0 * s,
                        y: cy - 5.0 * s,
                    });
                    sink.AddLine(D2D_POINT_2F {
                        x: cx + 5.0 * s,
                        y: cy - 3.0 * s,
                    });
                    sink.AddLine(D2D_POINT_2F {
                        x: cx - 2.0 * s,
                        y: cy + 4.0 * s,
                    });
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    let _ = sink.Close();
                    rt.DrawGeometry(&geo, brush, 1.25 * s, stroke);
                }
            }
            // Grip collar band
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx + 1.4 * s,
                    y: cy - 3.4 * s,
                },
                D2D_POINT_2F {
                    x: cx + 3.4 * s,
                    y: cy - 1.4 * s,
                },
                brush,
                1.1 * s,
                stroke,
            );
        }
        DeviceKind::Camera => {
            // Camera body + viewfinder bump + centered lens ring
            let body = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 6.4 * s,
                    top: cy - 3.2 * s,
                    right: cx + 6.4 * s,
                    bottom: cy + 5.0 * s,
                },
                radiusX: 1.7 * s,
                radiusY: 1.7 * s,
            };
            rt.DrawRoundedRectangle(&body, brush, sw, stroke);
            // Viewfinder hump
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 2.6 * s,
                    y: cy - 3.3 * s,
                },
                D2D_POINT_2F {
                    x: cx - 1.7 * s,
                    y: cy - 5.2 * s,
                },
                brush,
                1.2 * s,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 1.7 * s,
                    y: cy - 5.2 * s,
                },
                D2D_POINT_2F {
                    x: cx + 1.7 * s,
                    y: cy - 5.2 * s,
                },
                brush,
                1.2 * s,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx + 1.7 * s,
                    y: cy - 5.2 * s,
                },
                D2D_POINT_2F {
                    x: cx + 2.6 * s,
                    y: cy - 3.3 * s,
                },
                brush,
                1.2 * s,
                stroke,
            );
            // Lens circle
            rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: cx,
                        y: cy + 0.9 * s,
                    },
                    radiusX: 2.3 * s,
                    radiusY: 2.3 * s,
                },
                brush,
                1.25 * s,
                stroke,
            );
        }
        DeviceKind::Other => {
            // Crisp Bluetooth rune + subtle wireless wave accent
            let pts = [
                D2D_POINT_2F {
                    x: cx - 2.6 * s,
                    y: cy - 2.3 * s,
                },
                D2D_POINT_2F {
                    x: cx + 2.8 * s,
                    y: cy + 2.4 * s,
                },
                D2D_POINT_2F {
                    x: cx,
                    y: cy + 4.8 * s,
                },
                D2D_POINT_2F {
                    x: cx,
                    y: cy - 4.8 * s,
                },
                D2D_POINT_2F {
                    x: cx + 2.8 * s,
                    y: cy - 2.4 * s,
                },
                D2D_POINT_2F {
                    x: cx - 2.6 * s,
                    y: cy + 2.3 * s,
                },
            ];
            for seg in pts.windows(2) {
                rt.DrawLine(seg[0], seg[1], brush, 1.25 * s, stroke);
            }
        }
    }
}

/// Draws a smooth circular refresh glyph rotated by `angle_rad` around `(cx, cy)`.
pub(super) unsafe fn draw_refresh_icon(
    d2d_factory: &ID2D1Factory1,
    rt: &ID2D1DCRenderTarget,
    cx: f32,
    cy: f32,
    s: f32,
    angle_rad: f32,
    brush: &ID2D1SolidColorBrush,
    stroke: Option<&ID2D1StrokeStyle>,
) {
    let mut prev = Matrix3x2::default();
    rt.GetTransform(&mut prev);

    if angle_rad.abs() > 0.001 {
        let (sin_a, cos_a) = angle_rad.sin_cos();
        let rot = Matrix3x2 {
            M11: cos_a,
            M12: sin_a,
            M21: -sin_a,
            M22: cos_a,
            M31: cx - cx * cos_a + cy * sin_a,
            M32: cy - cx * sin_a - cy * cos_a,
        };
        rt.SetTransform(&rot);
    }

    let r = 4.6 * s;
    if let Ok(geo) = d2d_factory.CreatePathGeometry() {
        if let Ok(sink) = geo.Open() {
            let start = D2D_POINT_2F {
                x: cx + r * 0.72,
                y: cy + r * 0.68,
            };
            let end = D2D_POINT_2F {
                x: cx + r * 0.76,
                y: cy - r * 0.65,
            };
            sink.BeginFigure(start, D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: end,
                size: D2D_SIZE_F {
                    width: r,
                    height: r,
                },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_LARGE,
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            rt.DrawGeometry(&geo, brush, 1.3 * s, stroke);

            rt.DrawLine(
                end,
                D2D_POINT_2F {
                    x: end.x - 2.6 * s,
                    y: end.y - 0.1 * s,
                },
                brush,
                1.3 * s,
                stroke,
            );
            rt.DrawLine(
                end,
                D2D_POINT_2F {
                    x: end.x + 0.1 * s,
                    y: end.y - 2.6 * s,
                },
                brush,
                1.3 * s,
                stroke,
            );
        }
    }

    if angle_rad.abs() > 0.001 {
        rt.SetTransform(&prev);
    }
}

/// Draws a crisp filled lightning bolt centered at `(cx, cy)`.
pub(super) unsafe fn draw_charging_bolt(
    d2d_factory: &ID2D1Factory1,
    rt: &ID2D1DCRenderTarget,
    cx: f32,
    cy: f32,
    s: f32,
    brush: &ID2D1SolidColorBrush,
) {
    if let Ok(geo) = d2d_factory.CreatePathGeometry() {
        if let Ok(sink) = geo.Open() {
            let pts = [
                D2D_POINT_2F {
                    x: cx + 0.7 * s,
                    y: cy - 4.4 * s,
                },
                D2D_POINT_2F {
                    x: cx - 2.6 * s,
                    y: cy + 0.3 * s,
                },
                D2D_POINT_2F {
                    x: cx - 0.2 * s,
                    y: cy + 0.3 * s,
                },
                D2D_POINT_2F {
                    x: cx - 0.8 * s,
                    y: cy + 4.4 * s,
                },
                D2D_POINT_2F {
                    x: cx + 2.6 * s,
                    y: cy - 0.4 * s,
                },
                D2D_POINT_2F {
                    x: cx + 0.2 * s,
                    y: cy - 0.4 * s,
                },
            ];
            sink.BeginFigure(pts[0], D2D1_FIGURE_BEGIN_FILLED);
            for pt in &pts[1..] {
                sink.AddLine(*pt);
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            rt.FillGeometry(&geo, brush, None);
        }
    }
}
