//! Names of the pairs in the PairFactory (post 1577628341844975657): nobody may take the name of an
//! existing pair, so `upgrade_child_contract` always reaches the pair the Factory created.
mod common;

use casper_trade_contracts::pair::errors::PairError;
use casper_trade_contracts::pair::{PairFactoryContractDeployed, PairHostRef};
use casper_trade_contracts::sample_tokens::{SampleToken, SampleTokenInitArgs};
use casper_trade_contracts::utils::expand_to_18_decimals;
use common::{setup, TestContext};
use odra::host::{Deployer, HostRef};
use odra::prelude::*;

/// Upgrades the child stored under `name` and returns the address the PairFactory upgraded.
fn upgrade_by_name(context: &mut TestContext, name: &str) -> Address {
    context.env.set_caller(context.owner);
    context
        .pair_factory
        .upgrade_child_contract(name.to_string());
    let event: PairFactoryContractDeployed =
        context.env.get_event(&context.pair_factory, -1).unwrap();
    assert_eq!(event.contract_name, name);
    event.contract_address
}

// (a) A second child under the name of an existing pair is refused, whoever asks.
#[test]
fn a_taken_pair_name_cannot_be_reused() {
    let mut context = setup();
    let name = context.pair_name();
    let taken = Err(OdraError::ExecutionError(
        ExecutionError::CannotOverrideKeys,
    ));
    for caller in [context.alice, context.owner] {
        context.env.set_caller(caller);
        let second = context.pair_factory.try_new_contract(
            name.clone(),
            context.factory.address(),
            context.token0.address(),
            context.token1.address(),
            context.router.address(),
        );
        assert_eq!(second.map(|r| r.0), taken);
    }
    assert_eq!(upgrade_by_name(&mut context, &name), context.pair.address());
}

// (b) A fake token with the symbol of a real one makes a pair through the Factory, but the new pair
// gets its own name: the real pair keeps its name and its upgrades.
#[test]
fn a_fake_token_with_the_same_symbol_does_not_take_the_name() {
    let mut context = setup();
    let real_name = context.pair_name();
    context.env.set_caller(context.alice);
    // The LP symbol is built from the token symbols in address order: the fake copies token1 and
    // must sort after token0, like token1 does.
    let fake = loop {
        let fake = SampleToken::deploy(
            &context.env,
            SampleTokenInitArgs {
                name: context.token1.name(),
                symbol: context.token1.symbol(),
                decimals: 18,
                initial_supply: expand_to_18_decimals(1000),
            },
        );
        if fake.address() > context.token0.address() {
            break fake;
        }
    };
    let fake_pair = context
        .factory
        .create_pair(context.token0.address(), fake.address());
    let fake_pair_ref = PairHostRef::new(fake_pair, context.env.clone());
    // Same LP symbol as the real pair (it is built from the token symbols)...
    assert_eq!(fake_pair_ref.symbol(), context.pair.symbol());
    // ...but another name in the PairFactory.
    let fake_name = context
        .factory
        .get_pair_name(context.token0.address(), fake.address());
    assert_ne!(fake_name, real_name);

    assert_eq!(
        upgrade_by_name(&mut context, &real_name),
        context.pair.address()
    );
    assert_eq!(upgrade_by_name(&mut context, &fake_name), fake_pair);
}

// (c) A child named like a key of the PairFactory itself (`state`, `__events`, an access token) is
// refused, so the PairFactory keeps its own keys.
#[test]
fn a_child_cannot_take_a_key_of_the_pair_factory() {
    let mut context = setup();
    let access_token = format!("{}_access_token", context.pair_name());
    context.env.set_caller(context.alice);
    for name in ["state", "__events", access_token.as_str()] {
        let child = context.pair_factory.try_new_contract(
            name.to_string(),
            context.factory.address(),
            context.token0.address(),
            context.wcspr_partner.address(),
            context.router.address(),
        );
        assert_eq!(
            child.map(|r| r.0),
            Err(OdraError::ExecutionError(
                ExecutionError::CannotOverrideKeys
            )),
            "name {name}"
        );
    }
    // The PairFactory still works: the Factory creates a pair and the owner upgrades it.
    let partner = context.wcspr_partner.address();
    let pair = context
        .factory
        .create_pair(context.token0.address(), partner);
    let name = context
        .factory
        .get_pair_name(context.token0.address(), partner);
    assert_eq!(upgrade_by_name(&mut context, &name), pair);
}

// A pair made by calling the PairFactory directly is refused, even under a free name.
#[test]
fn a_free_name_does_not_let_an_account_create_a_pair() {
    let mut context = setup();
    context.env.set_caller(context.alice);
    let child = context.pair_factory.try_new_contract(
        "lp_free".to_string(),
        context.factory.address(),
        context.token0.address(),
        context.wcspr_partner.address(),
        context.router.address(),
    );
    assert_eq!(child.map(|r| r.0), Err(PairError::Forbidden.into()));
    // Naming the caller itself as the factory does not help: an account is not a factory contract.
    let child = context.pair_factory.try_new_contract(
        "lp_free".to_string(),
        context.alice,
        context.token0.address(),
        context.wcspr_partner.address(),
        context.router.address(),
    );
    assert_eq!(child.map(|r| r.0), Err(PairError::Forbidden.into()));
}
