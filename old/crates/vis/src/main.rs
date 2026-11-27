use plotters::prelude::*;

const N_SAMP: usize = 1000;
const DT: f64 = 1. / N_SAMP as f64;

const START: f64 = 0.;
const END: f64 = 1.;

// fn square(t: &[f64]) -> Vec<f64> {
//     t.iter()
//         .map(|t| if *t < END / 2. { -1. } else { 1. })
//         .collect()
// }

// fn polyblep(t: &[f64]) -> Vec<f64> {
//     // let dt = DT * 16.;
//     let dt = DT;
//     t.iter()
//         .map(|t| {
//             let mut t = *t;
//             if t < dt {
//                 t /= dt;
//                 t + t - t * t - 1.
//             } else if t > END - dt {
//                 t = (t - 1.) / dt;
//                 t * t + t + t + 1.
//             } else {
//                 0.
//             }
//         })
//         .collect()
// }

fn polyblep(mut t: f64, dt: f64) -> f64 {
    if t < dt {
        t /= dt;
        t + t - t * t - 1.
    } else if t > END - dt {
        t = (t - 1.) / dt;
        t * t + t + t + 1.
    } else {
        0.
    }
}

fn polyblep_square(t: &[f64]) -> Vec<f64> {
    t.iter()
        .map(|t| {
            let t = *t;

            let mut s = if t < END / 2. { 1. } else { -1. };

            s += polyblep(t, DT * 32.);
            s -= polyblep((t + (END / 2.)) % END, DT * 32.);

            s
        })
        .collect()
}

fn main() {
    let path = "plot.png";
    let root = BitMapBackend::new(path, (1024, 512)).into_drawing_area();
    root.fill(&WHITE).unwrap();

    let mut chart = ChartBuilder::on(&root)
        .margin(20)
        .x_label_area_size(30)
        .y_label_area_size(40)
        .caption("Signal", ("sans-serif", 20))
        .build_cartesian_2d(START..END, -1f64..1f64)
        .unwrap();

    chart.configure_mesh().draw().unwrap();

    let t: Vec<f64> = (0..N_SAMP).map(|i| i as f64 / N_SAMP as f64).collect();

    let polyblep_square = polyblep_square(&t);

    chart
        .draw_series(LineSeries::new(
            t.iter().zip(polyblep_square.iter()).map(|(&x, &y)| (x, y)),
            &BLUE,
        ))
        .unwrap();

    // let polyblep = polyblep(&t);

    // chart
    //     .draw_series(LineSeries::new(
    //         t.iter().zip(polyblep.iter()).map(|(&x, &y)| (x, y)),
    //         &RED,
    //     ))
    //     .unwrap();

    root.present().unwrap();
    println!("Wrote {path}");

    // Open the image
    #[cfg(target_os = "macos")]
    std::process::Command::new("open")
        .arg(path)
        .spawn()
        .unwrap();
}
