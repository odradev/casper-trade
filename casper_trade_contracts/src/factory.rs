use crate::factory::errors::FactoryError;
use crate::pair::events::{FactoryInitialized, FeeToUpdated};
use crate::pair::PairFactoryContractRef;
use crate::router::errors::LibraryError::{IdenticalAddresses, ZeroAddress};
use crate::utils::{child_name, contract_symbol, sort_tokens, zero_address};
use odra::prelude::*;
use odra::ContractRef;
use odra_modules::access::{AccessControl, DEFAULT_ADMIN_ROLE};
use odra_modules::cep18_token::Cep18ContractRef;
use odra_modules::dapp::DappContractBase;

#[odra::event]
pub struct PairCreated {
    pub token0: Address,
    pub token1: Address,
    pub pair: Address,
    pub contract_name: String,
}

#[odra::module(events = [PairCreated, FeeToUpdated, FactoryInitialized], errors = FactoryError)]
pub struct Factory {
    fee_to: Var<Option<Address>>,
    pairs: Mapping<(Address, Address), Address>,
    pair_factory: Var<Address>,
    access_control: SubModule<AccessControl>,
    dapp: SubModule<DappContractBase>,
    // New fields go last: the storage of a deployed factory keeps its layout.
    /// The name each pair is stored under in the `PairFactory` (the name `upgrade_child_contract`
    /// takes). Pairs created before it existed have no entry: their name is `contract_symbol`.
    pair_names: Mapping<Address, String>,
    /// `REVISION` once the factory runs the code with `pair_names` (set by `init` and `upgrade`).
    revision: Var<u8>,
}

/// The revision of the Factory's code: 1 is the child-name fix (`pair_names`).
pub const REVISION: u8 = 1;

#[odra::module]
impl Factory {
    /// Initializes the factory with the given fee to address.
    ///
    /// If fee to is None, the factory will not charge any fees.
    ///
    /// The factory joins the dapp afterwards: an admin points it to the dapp registry (the Router)
    /// with `set_dapp_registry`, and the registry's owner registers it as a registrar. It creates
    /// pairs only from then on, since it registers every pair it creates.
    pub fn init(&mut self, fee_to: Option<Address>, pair_factory: Address) {
        let caller = self.env().caller();
        self.revision.set(REVISION);
        self.fee_to.set(fee_to);
        self.pair_factory.set(pair_factory);
        self.access_control
            .unchecked_grant_role(&DEFAULT_ADMIN_ROLE, &caller);

        self.env().emit_event(FactoryInitialized {
            fee_to,
            pair_factory,
        });
    }

    /// Upgrades the factory; `dapp_registry` points an already deployed factory to the registry.
    pub fn upgrade(&mut self, dapp_registry: Option<Address>) {
        if let Some(dapp_registry) = dapp_registry {
            self.dapp.set_dapp_registry(&dapp_registry);
        }
        self.revision.set(REVISION);
    }

    /// The revision of the code the factory was installed or last upgraded with (0 before the
    /// child-name fix). A read call runs the caller's code on the chain's storage, so it is this
    /// stored value that tells an upgraded factory.
    pub fn revision(&self) -> u8 {
        self.revision.get_or_default()
    }

    /// Points the factory to a dapp registry. Only an admin may call it.
    pub fn set_dapp_registry(&mut self, registry: &Address) {
        self.assert_admin();
        self.dapp.set_dapp_registry(registry);
    }

    delegate! {
        to self.dapp {
            fn get_dapp_registry(&self) -> Address;
        }
    }

    /// Grants admin role to an address.
    pub fn register_admin(&mut self, admin: Address) {
        self.access_control.grant_role(&DEFAULT_ADMIN_ROLE, &admin);
    }

    /// Revokes admin role from an address.
    pub fn unregister_admin(&mut self, admin: Address) {
        self.access_control.revoke_role(&DEFAULT_ADMIN_ROLE, &admin);
    }

    /// Checks if an address has admin role.
    pub fn is_admin(&self, address: Address) -> bool {
        self.access_control.has_role(&DEFAULT_ADMIN_ROLE, &address)
    }

    /// Returns the `fee_to`
    pub fn fee_to(&self) -> Option<Address> {
        self.fee_to.get().unwrap_or_revert(self)
    }

    /// Sets `fee_to`
    pub fn set_fee_to(&mut self, fee_to: Option<Address>) {
        self.assert_admin();
        let old_fee_to = self.fee_to.get().unwrap_or_default();
        self.fee_to.set(fee_to);

        self.env().emit_event(FeeToUpdated {
            old: old_fee_to,
            new: fee_to,
        })
    }

    /// Creates a pair for the given tokens. If it exists, it will return existing one.
    pub fn create_pair(&mut self, token_a: Address, token_b: Address) -> Address {
        if token_a == token_b {
            self.revert(IdenticalAddresses)
        }

        let zero_address = zero_address();

        let (token0, token1) = sort_tokens(token_a, token_b);
        if token0 == zero_address {
            self.revert(ZeroAddress)
        }

        match self.pairs.get(&(token0, token1)) {
            None => {
                // The name in the PairFactory must not depend on anything a caller chooses (token
                // symbols are free to pick), or a pair of fake tokens could take the name of a real
                // pair. A pseudorandom name cannot be taken in advance either.
                let contract_name = child_name(&self.env().pseudorandom_bytes(16));

                let mut contract_factory = PairFactoryContractRef::new(
                    self.env(),
                    self.pair_factory
                        .get_or_revert_with(FactoryError::Misconfigured),
                );
                let pair = contract_factory
                    .new_contract(
                        contract_name.clone(),
                        self.env().self_address(),
                        token0,
                        token1,
                        self.dapp.register_address(),
                    )
                    .0;
                // The factory is a registrar of the dapp: the pair points to the registry and joins it.
                self.dapp.register(pair);
                self.pairs.set(&(token0, token1), pair);
                self.pair_names.set(&pair, contract_name.clone());
                self.env().emit_event(PairCreated {
                    token0,
                    token1,
                    pair,
                    contract_name,
                });
                pair
            }
            Some(pair) => pair,
        }
    }

    /// Returns the pair address for the given tokens, if it exists.
    pub fn get_pair(&self, token_a: Address, token_b: Address) -> Option<Address> {
        let (token0, token1) = sort_tokens(token_a, token_b);
        self.pairs.get(&(token0, token1))
    }

    /// Returns the name under which the pair of the tokens is stored in the PairFactory: the
    /// name to pass to `upgrade_child_contract`.
    pub fn get_pair_name(&self, token_a: Address, token_b: Address) -> String {
        let (token0, token1) = sort_tokens(token_a, token_b);
        let pair = self
            .pairs
            .get(&(token0, token1))
            .unwrap_or_revert_with(self, FactoryError::PairNotFound);
        self.pair_names.get(&pair).unwrap_or_else(|| {
            // A pair created before `pair_names`: it was stored under its LP token symbol.
            let token0_instance = Cep18ContractRef::new(self.env(), token0);
            let token1_instance = Cep18ContractRef::new(self.env(), token1);
            contract_symbol(&token0_instance.symbol(), &token1_instance.symbol())
        })
    }
}

impl Factory {
    fn assert_admin(&self) {
        if !self.is_admin(self.env().caller()) {
            self.env().revert(FactoryError::PermissionDenied);
        }
    }
}

pub mod errors {
    use odra::prelude::*;

    #[odra::odra_error]
    pub enum FactoryError {
        CreatingAPairWithoutMockingIt = 1,
        Misconfigured = 2,
        PermissionDenied = 3,
        PairNotFound = 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pair::PairFactory;
    use odra::host::{Deployer, NoArgs};

    #[test]
    fn test_admin_add_and_remove() {
        // Arrange: deploy Factory
        let env = odra_test::env();
        let deployer = env.get_account(0);
        let new_admin = env.get_account(1);
        let non_admin = env.get_account(2);

        let pair_factory = PairFactory::deploy(&env, NoArgs);

        let mut factory = Factory::deploy(
            &env,
            FactoryInitArgs {
                fee_to: None,
                pair_factory: pair_factory.address(),
            },
        );

        // Assert: deployer is automatically an admin after init
        assert!(factory.is_admin(deployer));

        // Assert: new_admin is not an admin initially
        assert!(!factory.is_admin(new_admin));

        // Act: deployer adds new_admin as admin
        env.set_caller(deployer);
        factory.register_admin(new_admin);

        // Assert: new_admin is now an admin
        assert!(factory.is_admin(new_admin));
        assert!(factory.is_admin(deployer)); // deployer is still admin

        // Act: deployer removes new_admin from admins
        factory.unregister_admin(new_admin);

        // Assert: new_admin is no longer an admin
        assert!(!factory.is_admin(new_admin));
        assert!(factory.is_admin(deployer)); // deployer is still admin

        // Assert: non_admin was never an admin
        assert!(!factory.is_admin(non_admin));
    }
}
