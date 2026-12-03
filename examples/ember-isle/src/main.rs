//! Ember Isle, the game the 3D tutorial builds: Pip gathers the eight
//! embers lying about a hilly island before night falls, while Mossbacks
//! give chase. The game is the `Isle` system of `app.vs`, stepped by the
//! rigid server; `steps/` holds the file as each earlier step of the
//! tutorial leaves it.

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
        let _ = viso::view!("../steps/step5.vs");
    }
}
