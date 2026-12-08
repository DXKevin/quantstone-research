//! Public lifecycle smoke strategy, not a recommended investment strategy.
use quantstone_strategy_runtime::{
    engine::{
        checkpoint::CheckpointStrategy,
        models::D,
        runner::{Context, Result, Strategy},
    },
    worker::{self, Settings},
};
#[derive(Default)]
struct BuyHold {
    bought: bool,
}
impl Strategy for BuyHold {
    fn handle_bar(&mut self, c: &mut Context<'_>) -> Result<()> {
        if !self.bought {
            c.order_value("000001.SZ", D::from(10000))?;
            self.bought = true;
        }
        Ok(())
    }
}
impl CheckpointStrategy for BuyHold {
    type State = bool;
    fn checkpoint_state(&self) -> Result<bool> {
        Ok(self.bought)
    }
    fn restore_state(&mut self, state: bool) -> Result<()> {
        self.bought = state;
        Ok(())
    }
}
fn main() {
    worker::main(BuyHold::default(), Settings::default())
}

impl worker::RuntimeStrategy for BuyHold {
    fn required_symbols(&self, _: &str) -> Result<Vec<String>> {
        Ok(vec!["000001.SZ".into()])
    }
}
