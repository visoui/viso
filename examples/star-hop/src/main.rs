//! Star Hop, the game the 2D tutorial builds: Pip runs and jumps about a
//! moonlit hollow catching mints against a 45-second clock. The game is the
//! `Hop` system of `app.vs`; `steps/` holds the file as each earlier step
//! of the tutorial leaves it.

mod app;

use app::App;

fn main() {
    viso::run::<App>();
}

#[cfg(test)]
mod tests {
    /// Each step of the tutorial compiles as the view it is pasted in as.
    #[test]
    fn every_step_of_the_tutorial_compiles() {
        let _ = viso::view!("../steps/step1.vs");
        let _ = viso::view!("../steps/step2.vs");
        let _ = viso::view!("../steps/step3.vs");
        let _ = viso::view!("../steps/step4.vs");
    }
}
