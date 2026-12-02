use casper_trade_contracts::factory::{Factory, FactoryUpgradeArgs};
use odra::host::{Deployer, HostEnv};
use odra::prelude::Addressable;
use odra_cli::{
    cspr,
    scenario::{Args, Error, Scenario, ScenarioMetadata},
    CommandArg, ContractProvider, DeployedContractsContainer,
};

/// Upgrades the Factory (the contract that creates pairs) in place, keeping its dapp registry.
/// `UpgradeFactory` upgrades the PairFactory.
pub struct UpgradeTradeFactory;

impl ScenarioMetadata for UpgradeTradeFactory {
    const NAME: &'static str = "UpgradeTradeFactory";
    const DESCRIPTION: &'static str =
        "Upgrade the Factory to the newest version, keeping its registry";
}

impl Scenario for UpgradeTradeFactory {
    fn args(&self) -> Vec<CommandArg> {
        vec![]
    }

    fn run(
        &self,
        env: &HostEnv,
        container: &DeployedContractsContainer,
        _args: Args,
    ) -> Result<(), Error> {
        let factory = container.contract_ref::<Factory>(env)?;
        odra_cli::log(format!(
            "Upgrading factory at address: {:?}",
            factory.address()
        ));
        env.set_gas(cspr!(800));
        let _ = Factory::try_upgrade(
            env,
            factory.address(),
            FactoryUpgradeArgs {
                dapp_registry: None,
            },
        )?;
        Ok(())
    }
}
