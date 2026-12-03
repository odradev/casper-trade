//! `UpgradeAll`: the whole upgrade of a deployed Trade to the child-name fix, in the order of the
//! runbook, as the admin: checks, PairFactory, Factory, every pair, checks again.
//!
//! The pairs and their names come from the chain (the Factory's `PairCreated` events), not from the
//! contracts file, so pairs created through the Router are upgraded too. Before anything is sent, the
//! names are checked against the PairFactory's own `PairFactoryContractDeployed` events: a pair whose
//! name was taken by another contract, or a child that took one of the PairFactory's own keys, stops
//! the upgrade, since an upgrade by that name would reach the other contract.
//!
//! It can be run again after a failure: a step that is already done is skipped. The Factory and the
//! pairs store their code revision when they are upgraded (`Factory::revision`, `Pair::revision`);
//! the PairFactory has no storage, so its upgrade is recorded in a state file. Read calls on a livenet
//! run this CLI's code on the chain's storage: only stored values tell what code a contract runs.
use super::dapp_registry::gas;
use casper_trade_contracts::factory::{
    Factory, FactoryHostRef, FactoryUpgradeArgs, PairCreated, REVISION as FACTORY_REVISION,
};
use casper_trade_contracts::pair::NEWEST_REVISION;
use casper_trade_contracts::pair::{
    PairFactory, PairFactoryContractDeployed, PairFactoryHostRef, PairHostRef,
};
use odra::casper_types::bytesrepr::FromBytes;
use odra::host::{Deployer, HostEnv, HostRef, NoArgs};
use odra::prelude::{Address, Addressable, BTreeMap};
use odra::schema::casper_contract_schema::NamedCLType;
use odra_cli::{
    scenario::{Args, Error, Scenario, ScenarioMetadata},
    CommandArg, ContractProvider, DeployedContractsContainer,
};

/// The gas limit of the Factory and pair upgrades: what `UpgradeTradeFactory` and `UpgradePairs` set
/// and were run with on casper-test (a limit below the use fails and costs the whole limit).
const UPGRADE_GAS: u64 = 800_000_000_000;

/// The chain name of Casper mainnet.
pub const MAINNET: &str = "casper";

pub struct UpgradeAll;

impl ScenarioMetadata for UpgradeAll {
    const NAME: &'static str = "UpgradeAll";
    const DESCRIPTION: &'static str = "Upgrade PairFactory, Factory and every pair to the child-name fix, with checks before and after (run with --dry_run true first)";
}

impl Scenario for UpgradeAll {
    fn args(&self) -> Vec<CommandArg> {
        vec![
            CommandArg::new(
                "chain",
                "The chain name, typed out: must be ODRA_CASPER_LIVENET_CHAIN_NAME",
                NamedCLType::String,
            )
            .required(),
            CommandArg::new(
                "dry_run",
                "true: only check and print the plan, send nothing",
                NamedCLType::Bool,
            ),
            CommandArg::new(
                "mainnet",
                "Must be true to run on Casper mainnet (chain `casper`)",
                NamedCLType::Bool,
            ),
        ]
    }

    fn run(
        &self,
        env: &HostEnv,
        container: &DeployedContractsContainer,
        args: Args,
    ) -> Result<(), Error> {
        let chain = args.get_single::<String>("chain")?;
        let dry_run = args.get_single::<bool>("dry_run").unwrap_or(false);
        let mainnet = args.get_single::<bool>("mainnet").unwrap_or(false);
        let configured = std::env::var("ODRA_CASPER_LIVENET_CHAIN_NAME").unwrap_or_default();
        check_chain(&chain, &configured, mainnet)
            .map_err(|message| Error::OdraError { message })?;
        let contracts = Contracts {
            pair_factory: container.contract_ref::<PairFactory>(env)?.address(),
            factory: container.contract_ref::<Factory>(env)?.address(),
        };
        let state_file = format!("resources/{}-upgrade-all.state", chain);
        upgrade_all(env, &contracts, dry_run, &state_file)
            .map_err(|message| Error::OdraError { message })
    }
}

/// The contracts the upgrade starts from.
pub struct Contracts {
    pub pair_factory: Address,
    pub factory: Address,
}

/// A pair as the Factory announced it.
pub struct PairInfo {
    pub token0: Address,
    pub token1: Address,
    pub pair: Address,
    /// The name the PairFactory stores the pair under.
    pub name: String,
}

/// Refuses a chain other than the one the livenet client is set up for (`configured`), and mainnet
/// without `mainnet`.
pub fn check_chain(chain: &str, configured: &str, mainnet: bool) -> Result<(), String> {
    if chain != configured {
        return Err(format!(
            "--chain {chain} is not ODRA_CASPER_LIVENET_CHAIN_NAME ({configured:?}): refusing to run"
        ));
    }
    if chain == MAINNET {
        log("!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!");
        log("!!  CASPER MAINNET: this upgrades the live Trade contracts.           !!");
        log("!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!");
        if !mainnet {
            return Err("chain `casper` is mainnet: add --mainnet true to run".to_string());
        }
    }
    Ok(())
}

/// The whole upgrade. `dry_run` checks and prints the plan only. The error is the reason it stopped.
pub fn upgrade_all(
    env: &HostEnv,
    contracts: &Contracts,
    dry_run: bool,
    state_file: &str,
) -> Result<(), String> {
    let mut factory = FactoryHostRef::new(contracts.factory, env.clone());
    let mut pair_factory = PairFactoryHostRef::new(contracts.pair_factory, env.clone());

    // 1. Checks.
    log("1. Checks (read only)");
    let pairs = read_pairs(env, contracts.factory)?;
    for pair in &pairs {
        if factory.get_pair(pair.token0, pair.token1) != Some(pair.pair) {
            return Err(format!(
                "the Factory does not return {} for its own PairCreated tokens: wrong contracts file or chain?",
                pair.pair.to_formatted_string()
            ));
        }
    }
    let children = read_children(env, contracts.pair_factory)?;
    check_names(&pairs, &children)?;
    log(format!(
        "   {} pairs, every name points to its pair",
        pairs.len()
    ));
    let pair_factory_done = std::fs::read_to_string(state_file)
        .map(|s| s.contains("pair_factory"))
        .unwrap_or(false);
    let factory_done = factory_is_upgraded(&mut factory, &pairs)?;
    let pairs_done: Vec<bool> = pairs
        .iter()
        .map(|p| pair_is_upgraded(env, p.pair))
        .collect();

    // The plan.
    log("   Plan:");
    let mark = |done: bool| {
        if done {
            "already upgraded, skip"
        } else {
            "upgrade"
        }
    };
    log(format!(
        "   - PairFactory {}: {}",
        contracts.pair_factory.to_formatted_string(),
        mark(pair_factory_done || factory_done || pairs_done.iter().any(|d| *d))
    ));
    log(format!(
        "   - Factory {}: {}",
        contracts.factory.to_formatted_string(),
        mark(factory_done)
    ));
    for (pair, done) in pairs.iter().zip(&pairs_done) {
        log(format!(
            "   - pair {} ({:?}): {}",
            pair.pair.to_formatted_string(),
            pair.name,
            mark(*done)
        ));
    }
    if dry_run {
        log("Dry run: nothing sent.");
        return Ok(());
    }

    // 2. The PairFactory. Once anything later is upgraded, so is the PairFactory.
    log("2. PairFactory");
    if pair_factory_done || factory_done || pairs_done.iter().any(|d| *d) {
        log("   already upgraded, skipped");
    } else {
        env.set_gas(gas::PAIR_FACTORY); // 800 CSPR
        PairFactory::try_upgrade(env, contracts.pair_factory, NoArgs)
            .map_err(|e| format!("PairFactory upgrade failed: {e:?}"))?;
        let _ = std::fs::write(state_file, "pair_factory\n");
        log(format!("   upgraded{}", gas_used(env)));
    }

    // 3. The Factory.
    log("3. Factory");
    if factory_done {
        log("   already upgraded, skipped");
    } else {
        env.set_gas(UPGRADE_GAS);
        Factory::try_upgrade(
            env,
            contracts.factory,
            FactoryUpgradeArgs {
                dapp_registry: None,
            },
        )
        .map_err(|e| format!("Factory upgrade failed: {e:?}"))?;
        log(format!("   upgraded{}", gas_used(env)));
    }
    // The upgraded Factory must know every pair by the name the PairFactory stores it under.
    for pair in &pairs {
        let name = factory
            .try_get_pair_name(pair.token0, pair.token1)
            .map_err(|e| {
                format!(
                    "get_pair_name of {}: {e:?}",
                    pair.pair.to_formatted_string()
                )
            })?;
        if name != pair.name {
            return Err(format!(
                "the Factory names {} {name:?}, its PairCreated event {:?}: stopping before the pairs",
                pair.pair.to_formatted_string(),
                pair.name
            ));
        }
    }

    // 4. The pairs.
    log("4. Pairs");
    for (pair, done) in pairs.iter().zip(&pairs_done) {
        let label = format!("{} ({:?})", pair.pair.to_formatted_string(), pair.name);
        if *done {
            log(format!("   {label}: already upgraded, skipped"));
            continue;
        }
        env.set_gas(UPGRADE_GAS);
        pair_factory
            .try_upgrade_child_contract(pair.name.clone())
            .map_err(|e| format!("upgrade of {label} failed: {e:?}"))?;
        // The PairFactory names the package it upgraded: it must be the pair.
        let event: PairFactoryContractDeployed = env
            .get_event(&pair_factory, -1)
            .map_err(|e| format!("cannot read the upgrade event of {label}: {e:?}"))?;
        if event.contract_address != pair.pair || event.contract_name != pair.name {
            return Err(format!(
                "the upgrade by {:?} reached {}, not the pair {}: STOP",
                pair.name,
                event.contract_address.to_formatted_string(),
                pair.pair.to_formatted_string()
            ));
        }
        log(format!("   {label}: upgraded{}", gas_used(env)));
    }

    // 5. Checks after.
    log("5. Checks after");
    for pair in &pairs {
        let label = pair.pair.to_formatted_string();
        if factory.get_pair(pair.token0, pair.token1) != Some(pair.pair) {
            return Err(format!("{label}: the Factory no longer returns it"));
        }
        if !pair_is_upgraded(env, pair.pair) {
            return Err(format!("{label}: not on the new code"));
        }
        let (reserve0, reserve1, _) = PairHostRef::new(pair.pair, env.clone()).get_reserves();
        log(format!("   {label}: ok, reserves {reserve0} / {reserve1}"));
    }
    log("Done: PairFactory, Factory and every pair are upgraded.");
    Ok(())
}

/// Every pair from the Factory's `PairCreated` events.
pub fn read_pairs(env: &HostEnv, factory: Address) -> Result<Vec<PairInfo>, String> {
    let count = env.events_count(&factory);
    let mut pairs = vec![];
    for index in 0..count {
        let bytes = env
            .get_event_bytes(&factory, index)
            .map_err(|e| format!("cannot read event {index} of the Factory: {e:?}"))?;
        // The Factory emits other events too; only `PairCreated` parses.
        if let Ok((event, _)) = PairCreated::from_bytes(&bytes) {
            pairs.push(PairInfo {
                token0: event.token0,
                token1: event.token1,
                pair: event.pair,
                name: event.contract_name,
            });
        }
    }
    Ok(pairs)
}

/// The contract each name of the PairFactory points to: the last `PairFactoryContractDeployed` event
/// with that name (an install moves the name, an upgrade names the same package again).
pub fn read_children(
    env: &HostEnv,
    pair_factory: Address,
) -> Result<BTreeMap<String, Address>, String> {
    let count = env.events_count(&pair_factory);
    let mut children = BTreeMap::new();
    for index in 0..count {
        let bytes = env
            .get_event_bytes(&pair_factory, index)
            .map_err(|e| format!("cannot read event {index} of the PairFactory: {e:?}"))?;
        if let Ok((event, _)) = PairFactoryContractDeployed::from_bytes(&bytes) {
            children.insert(event.contract_name, event.contract_address);
        }
    }
    Ok(children)
}

/// Stops on a pair whose name another contract took, and on a child named like a key of the
/// PairFactory itself. Children created outside the Factory under other names are only listed.
pub fn check_names(pairs: &[PairInfo], children: &BTreeMap<String, Address>) -> Result<(), String> {
    let reserved: Vec<&String> = children
        .keys()
        .filter(|name| {
            *name == "state" || name.starts_with("__") || name.ends_with("_access_token")
        })
        .collect();
    if !reserved.is_empty() {
        return Err(format!(
            "children named like the PairFactory's own keys: {reserved:?}. The PairFactory may be broken; do not upgrade, see the runbook"
        ));
    }
    let taken: Vec<String> = pairs
        .iter()
        .filter(|pair| children.get(&pair.name) != Some(&pair.pair))
        .map(|pair| {
            format!(
                "{:?}: pair {}, the name points to {}",
                pair.name,
                pair.pair.to_formatted_string(),
                children
                    .get(&pair.name)
                    .map(|a| a.to_formatted_string())
                    .unwrap_or_else(|| "nothing".to_string())
            )
        })
        .collect();
    if !taken.is_empty() {
        return Err(format!(
            "names taken by another contract (these pairs can no longer be upgraded through the PairFactory; do not upgrade, see the runbook): {}",
            taken.join("; ")
        ));
    }
    let extra: Vec<&String> = children
        .keys()
        .filter(|name| !pairs.iter().any(|pair| &pair.name == *name))
        .collect();
    if !extra.is_empty() {
        log(format!(
            "   note: children created outside the Factory (not upgraded, not pairs of Trade): {extra:?}"
        ));
    }
    Ok(())
}

/// The Factory stores its code revision when it is upgraded; 0 before the fix.
fn factory_is_upgraded(factory: &mut FactoryHostRef, _pairs: &[PairInfo]) -> Result<bool, String> {
    Ok(factory.revision() >= FACTORY_REVISION)
}

/// A pair stores `NEWEST_REVISION` when it is upgraded (or created) by the current code.
fn pair_is_upgraded(env: &HostEnv, pair: Address) -> bool {
    PairHostRef::new(pair, env.clone()).revision() >= NEWEST_REVISION
}

fn gas_used(env: &HostEnv) -> String {
    match env.gas_report().into_iter().last() {
        Some(report) => format!(", {report}"),
        None => String::new(),
    }
}

fn log(message: impl AsRef<str>) {
    odra_cli::log(message.as_ref());
}

#[cfg(test)]
mod tests {
    use super::*;
    use casper_trade_contracts::factory::FactoryInitArgs;
    use casper_trade_contracts::router::{Router, RouterInitArgs};
    use casper_trade_contracts::sample_tokens::{SampleToken, SampleTokenInitArgs};
    use odra::casper_types::U256;
    use odra::host::InstallConfig;
    use odra_modules::wrapped_native::WrappedNativeToken;

    fn pair(name: &str, pair: Address) -> PairInfo {
        PairInfo {
            token0: pair,
            token1: pair,
            pair,
            name: name.to_string(),
        }
    }

    #[test]
    fn names_that_point_to_their_pairs_pass() {
        let env = odra_test::env();
        let (a, b, x) = (env.get_account(1), env.get_account(2), env.get_account(3));
        let pairs = vec![pair("A-B LP", a), pair("lp_00", b)];
        let mut children = BTreeMap::new();
        children.insert("A-B LP".to_string(), a);
        children.insert("lp_00".to_string(), b);
        assert_eq!(check_names(&pairs, &children), Ok(()));
        // A child created outside the Factory under another name is only listed.
        children.insert("Fake".to_string(), x);
        assert_eq!(check_names(&pairs, &children), Ok(()));
    }

    #[test]
    fn a_taken_or_reserved_name_stops_the_upgrade() {
        let env = odra_test::env();
        let (a, x) = (env.get_account(1), env.get_account(3));
        let pairs = vec![pair("A-B LP", a)];
        let mut children = BTreeMap::new();
        children.insert("A-B LP".to_string(), x);
        assert!(check_names(&pairs, &children)
            .unwrap_err()
            .contains("names taken"));
        children.insert("A-B LP".to_string(), a);
        for name in ["state", "__events_schema", "A-B LP_access_token"] {
            let mut children = children.clone();
            children.insert(name.to_string(), x);
            assert!(
                check_names(&pairs, &children)
                    .unwrap_err()
                    .contains("own keys"),
                "{name}"
            );
        }
    }

    #[test]
    fn the_chain_must_be_the_configured_one_and_mainnet_needs_the_flag() {
        assert!(check_chain("casper-test", "casper-net-1", false).is_err());
        assert_eq!(check_chain("casper-test", "casper-test", false), Ok(()));
        assert!(check_chain("casper", "casper", false).is_err());
        assert_eq!(check_chain("casper", "casper", true), Ok(()));
    }

    /// On a deployment of the new code everything is already upgraded: the checks pass, nothing is
    /// sent, and the pairs still work.
    #[test]
    fn a_new_deployment_is_checked_and_skipped() {
        let env = odra_test::env();
        let pair_factory =
            PairFactory::deploy_with_cfg(&env, NoArgs, InstallConfig::upgradable::<PairFactory>());
        let mut factory = Factory::deploy_with_cfg(
            &env,
            FactoryInitArgs {
                fee_to: None,
                pair_factory: pair_factory.address(),
            },
            InstallConfig::upgradable::<Factory>(),
        );
        let wcspr = WrappedNativeToken::deploy(&env, NoArgs);
        let mut router = Router::deploy_with_cfg(
            &env,
            RouterInitArgs {
                factory: factory.address(),
                wcspr: wcspr.address(),
            },
            InstallConfig::upgradable::<Router>(),
        );
        factory.set_dapp_registry(&router.address());
        router.add_dapp_contract(&factory.address(), true);
        let token = |symbol: &str| {
            SampleToken::deploy(
                &env,
                SampleTokenInitArgs {
                    name: symbol.to_string(),
                    symbol: symbol.to_string(),
                    decimals: 18,
                    initial_supply: U256::from(1_000_000u64),
                },
            )
            .address()
        };
        let (a, b) = (token("TKA"), token("TKB"));
        let p1 = factory.create_pair(a, b);
        let p2 = factory.create_pair(a, wcspr.address());
        let contracts = Contracts {
            pair_factory: pair_factory.address(),
            factory: factory.address(),
        };
        let state = std::env::temp_dir().join("upgrade-all-test.state");
        let state = state.to_str().unwrap();
        let _ = std::fs::remove_file(state);

        let pairs = read_pairs(&env, factory.address()).unwrap();
        assert_eq!(
            pairs.iter().map(|p| p.pair).collect::<Vec<_>>(),
            vec![p1, p2]
        );
        let children = read_children(&env, pair_factory.address()).unwrap();
        assert_eq!(children.len(), 2);

        let events = env.events_count(&pair_factory);
        assert_eq!(upgrade_all(&env, &contracts, true, state), Ok(()));
        assert_eq!(upgrade_all(&env, &contracts, false, state), Ok(()));
        assert_eq!(
            env.events_count(&pair_factory),
            events,
            "nothing was upgraded"
        );
    }
}
