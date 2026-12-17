use odra::{
    casper_types::{bytesrepr::Bytes, U256},
    prelude::*,
    ContractRef,
};
use odra_modules::cep18_token::{Cep18, Cep18ContractRef};
use odra_modules::dapp::DappContractBase;

use crate::pair::events::{PairInitialized, ProtocolFeeMinted, SkimExcess};
use crate::utils::{contract_name, contract_symbol};
use crate::{
    callee::CasperTradeCalleeContractRef,
    factory::FactoryContractRef,
    pair::{
        errors::PairError,
        events::{PairBurn, PairMint, PairSwap, PairSync},
    },
    utils::zero_address,
};

pub mod errors;
pub mod events;

pub const MINIMUM_LIQUIDITY: u64 = 1000;
/// 4: the child-name fix (a pair upgraded to it, or created by it, has 4).
pub const NEWEST_REVISION: u8 = 4;

pub const TOKEN0_KEY: &str = "token0";
pub const TOKEN1_KEY: &str = "token1";

/// Pair contract - implementation based on Uniswap V2
#[odra::module(factory=on, events = [PairMint, PairBurn, PairSwap, PairSync, PairInitialized, SkimExcess, ProtocolFeeMinted], errors = PairError)]
pub struct Pair {
    pub token: SubModule<Cep18>,
    pub factory: Var<Address>,
    pub token0: Var<Address>,
    pub token0_decimals: Var<u8>,
    pub token1: Var<Address>,
    pub token1_decimals: Var<u8>,
    pub reserve0: Var<U256>,
    pub reserve1: Var<U256>,
    pub k_last: Var<U256>,
    pub block_timestamp_last: Var<u64>,
    pub price0_cumulative_last: Var<U256>,
    pub price1_cumulative_last: Var<U256>,
    pub revision: Var<u8>,
    pub dapp: SubModule<DappContractBase>,
}

/// Module implementation
#[odra::module(factory=on)]
impl Pair {
    delegate! {
        to self.token {
            fn total_supply(&self) -> U256;
            fn balance_of(&self, address: &Address) -> U256;
            fn transfer(&mut self, recipient: &Address, amount: &U256);
            fn transfer_from(&mut self, owner: &Address, recipient: &Address, amount: &U256);
            fn approve(&mut self, spender: &Address, amount: &U256);
            fn allowance(&self, owner: &Address, spender: &Address) -> U256;
            fn name(&self) -> String;
            fn symbol(&self) -> String;
        }
        to self.dapp {
            fn get_dapp_registry(&self) -> Address;
        }
    }

    /// Initializes the pair; the factory passes the dapp registry it belongs to.
    pub fn init(
        &mut self,
        factory: Address,
        token0: Address,
        token1: Address,
        dapp_registry: Address,
    ) {
        // Only a factory contract creates a pair, and it names itself as the pair's factory. In a
        // factory-created contract the caller is the caller of the PairFactory, so a pair made by
        // calling the PairFactory directly (an account, or a contract posing as another factory)
        // is refused.
        if !factory.is_contract() || self.env().caller() != factory {
            self.env().revert(PairError::Forbidden);
        }
        self.factory.set(factory);
        self.revision.set(NEWEST_REVISION);
        self.dapp.set_dapp_registry(&dapp_registry);

        self.token0.set(token0);
        self.token1.set(token1);

        self.env().set_named_value(TOKEN0_KEY, token0);
        self.env().set_named_value(TOKEN1_KEY, token1);

        let token0_instance = Cep18ContractRef::new(self.env(), token0);
        let token1_instance = Cep18ContractRef::new(self.env(), token1);

        let token0_symbol = token0_instance.symbol();
        let token1_symbol = token1_instance.symbol();

        let token0_name = token0_instance.name();
        let token1_name = token1_instance.name();

        self.token0_decimals.set(token0_instance.decimals());
        self.token1_decimals.set(token1_instance.decimals());

        let name = contract_name(&token0_name, &token1_name);
        let symbol = contract_symbol(&token0_symbol, &token1_symbol);
        let decimals = 18;
        let initial_supply = U256::from(0);

        self.token.init(
            symbol.to_string(),
            name.to_string(),
            decimals,
            initial_supply,
        );
        self.env().emit_event(PairInitialized { token0, token1 });
    }

    /// The revision stored by the last `init` or `upgrade`: `NEWEST_REVISION` once the pair runs
    /// the current code. A read call runs the caller's code on the chain's storage, so it is the
    /// stored value, not the presence of this entry point, that tells an upgraded pair.
    pub fn revision(&self) -> u8 {
        self.revision.get_or_default()
    }

    pub fn upgrade(&mut self) {
        let current_revision = self.revision.get_or_default();

        if current_revision < 2 {
            let token0 = self
                .token0
                .get()
                .unwrap_or_revert_with(&self.env(), PairError::Misconfigured);
            let token1 = self
                .token1
                .get()
                .unwrap_or_revert_with(&self.env(), PairError::Misconfigured);

            self.env().set_named_value(TOKEN0_KEY, token0);
            self.env().set_named_value(TOKEN1_KEY, token1);
        }

        // The pair belongs to the registry its factory points to. A pair created before the dapp
        // registry (revision < 3, no registry set yet) joins it; a pair already in a registry follows
        // its factory to another one, which is how a forced migration moves the whole dapp.
        let factory_registry = self.factory_contract().get_dapp_registry();
        let registry_set = current_revision >= 3;
        if !registry_set || self.dapp.get_dapp_registry() != factory_registry {
            self.dapp.set_dapp_registry(&factory_registry);
        }

        self.revision.set(NEWEST_REVISION);
    }

    pub fn initialize(&mut self, token0: Address, token1: Address) {
        let factory = self
            .factory
            .get()
            .unwrap_or_revert_with(&self.env(), PairError::Misconfigured);
        let caller = self.env().caller();
        if factory != caller {
            self.env().revert(PairError::Forbidden);
        }
        self.token0.set(token0);
        self.env().set_named_value(TOKEN0_KEY, token0);
        self.token1.set(token1);
        self.env().set_named_value(TOKEN1_KEY, token1);

        let token0_instance = Cep18ContractRef::new(self.env(), token0);
        let token1_instance = Cep18ContractRef::new(self.env(), token1);

        let token0_symbol = token0_instance.symbol();
        let token1_symbol = token1_instance.symbol();

        let token0_name = token0_instance.name();
        let token1_name = token1_instance.name();

        self.token0_decimals.set(token0_instance.decimals());
        self.token1_decimals.set(token1_instance.decimals());

        let name = contract_name(&token0_name, &token1_name);
        let symbol = contract_symbol(&token0_symbol, &token1_symbol);
        let decimals = 18;
        let initial_supply = U256::from(0);

        self.token.init(
            symbol.to_string(),
            name.to_string(),
            decimals,
            initial_supply,
        );
        self.env().emit_event(PairInitialized { token0, token1 });
    }

    #[odra(non_reentrant)]
    pub fn mint(&mut self, to: Address) -> U256 {
        let zero_address = zero_address();
        let balance0 = self
            .token0_instance()
            .balance_of(&self.env().self_address());
        let balance1 = self
            .token1_instance()
            .balance_of(&self.env().self_address());
        let reserve0 = self.reserve0.get_or_default();
        let reserve1 = self.reserve1.get_or_default();

        let amount0 = balance0 - reserve0;
        let amount1 = balance1 - reserve1;

        let fee_on = self._mint_fee(reserve0, reserve1);
        let total_supply = self.total_supply();
        let minimum_liquidity = U256::from(MINIMUM_LIQUIDITY);
        let liquidity = if total_supply.is_zero() {
            // permanently lock the first MINIMUM_LIQUIDITY tokens
            self.token.raw_mint(&zero_address, &minimum_liquidity);
            (amount0 * amount1)
                .integer_sqrt()
                .checked_sub(minimum_liquidity)
                .unwrap_or_revert_with(&self.env(), PairError::InsufficientLiquidityMinted)
        } else {
            (amount0 * total_supply / reserve0).min(amount1 * total_supply / reserve1)
        };

        if liquidity.is_zero() {
            self.env().revert(PairError::InsufficientLiquidityMinted);
        }

        self.token.raw_mint(&to, &liquidity);
        self._update(balance0, balance1, reserve0, reserve1);

        if fee_on {
            // k_last should be set to the updated reserves, which are balances.
            self.k_last.set(balance0 * balance1);
        }

        self.env().emit_event(PairMint {
            sender: self.env().caller(),
            amount0,
            amount1,
        });

        liquidity
    }

    #[odra(non_reentrant)]
    pub fn burn(&mut self, to: Address) -> (U256, U256) {
        // Get reserves
        let reserve0 = self.reserve0.get_or_default();
        let reserve1 = self.reserve1.get_or_default();

        // Get current balances
        let balance0 = self
            .token0_instance()
            .balance_of(&self.env().self_address());
        let balance1 = self
            .token1_instance()
            .balance_of(&self.env().self_address());

        // Get liquidity (LP tokens held by this contract)
        let liquidity = self.balance_of(&self.env().self_address());

        // Mint fee if applicable
        let fee_on = self._mint_fee(reserve0, reserve1);
        let total_supply = self.total_supply();

        // Calculate amounts to return using balances ensures pro-rata distribution
        let amount0 = liquidity * balance0 / total_supply;
        let amount1 = liquidity * balance1 / total_supply;

        // Require both amounts > 0
        if amount0.is_zero() || amount1.is_zero() {
            self.env().revert(PairError::InsufficientLiquidityBurned);
        }

        // Burn liquidity tokens
        let self_address = self.env().self_address();
        self.token.raw_burn(&self_address, &liquidity);

        // Transfer tokens to recipient
        self.token0_instance().transfer(&to, &amount0);
        self.token1_instance().transfer(&to, &amount1);

        // Get new balances
        let balance0 = self
            .token0_instance()
            .balance_of(&self.env().self_address());
        let balance1 = self
            .token1_instance()
            .balance_of(&self.env().self_address());

        // Update reserves
        self._update(balance0, balance1, reserve0, reserve1);

        // Update kLast if fee is on
        if fee_on {
            // k_last should be set to the updated reserves, which are balances.
            self.k_last.set(balance0 * balance1);
        }

        // Emit Burn event
        self.env().emit_event(PairBurn {
            sender: self.env().caller(),
            amount0,
            amount1,
            to,
        });

        (amount0, amount1)
    }

    #[odra(non_reentrant)]
    pub fn swap(&mut self, amount0_out: U256, amount1_out: U256, to: Address, data: Option<Bytes>) {
        // Require at least one output amount to be > 0
        if amount0_out.is_zero() && amount1_out.is_zero() {
            self.env().revert(PairError::InsufficientOutputAmount);
        }

        // Get reserves
        let reserve0 = self.reserve0.get_or_default();
        let reserve1 = self.reserve1.get_or_default();

        // Require outputs are less than reserves
        if amount0_out >= reserve0 || amount1_out >= reserve1 {
            self.env().revert(PairError::InsufficientLiquidity);
        }

        // Get token addresses
        let token0_addr = self.token0.get_or_revert_with(PairError::NotInitialized);
        let token1_addr = self.token1.get_or_revert_with(PairError::NotInitialized);

        // Validate recipient is not one of the token addresses
        if to == token0_addr || to == token1_addr {
            self.env().revert(PairError::InvalidTo);
        }

        // Optimistically transfer tokens
        if !amount0_out.is_zero() {
            self.token0_instance().transfer(&to, &amount0_out);
        }
        if !amount1_out.is_zero() {
            self.token1_instance().transfer(&to, &amount1_out);
        }

        // Call the callback if data is provided
        if let Some(callback_data) = data {
            let callee = CasperTradeCalleeContractRef::new(self.env(), to);
            callee.casper_trade_call(self.env().caller(), amount0_out, amount1_out, callback_data);
        }

        // Get new balances
        let balance0 = self
            .token0_instance()
            .balance_of(&self.env().self_address());
        let balance1 = self
            .token1_instance()
            .balance_of(&self.env().self_address());

        // Calculate input amounts
        let amount0_in = if balance0 > reserve0 - amount0_out {
            balance0 - (reserve0 - amount0_out)
        } else {
            U256::zero()
        };

        let amount1_in = if balance1 > reserve1 - amount1_out {
            balance1 - (reserve1 - amount1_out)
        } else {
            U256::zero()
        };

        // Require at least one input amount > 0
        if amount0_in.is_zero() && amount1_in.is_zero() {
            self.env().revert(PairError::InsufficientInputAmount);
        }

        // Check K invariant with 0.3% fee
        // balance * 1000 - amount_in * 3 (0.3% fee)
        let balance0_adjusted = balance0 * U256::from(1000) - amount0_in * U256::from(3);
        let balance1_adjusted = balance1 * U256::from(1000) - amount1_in * U256::from(3);
        let k_adjusted = balance0_adjusted * balance1_adjusted;
        let k_original = reserve0 * reserve1 * U256::from(1000).pow(U256::from(2));

        if k_adjusted < k_original {
            self.env().revert(PairError::K);
        }

        // Update reserves
        self._update(balance0, balance1, reserve0, reserve1);

        // Emit Swap event
        self.env().emit_event(PairSwap {
            sender: self.env().caller(),
            amount0_in,
            amount1_in,
            amount0_out,
            amount1_out,
            to,
        });
    }

    /// Returns reserves and last block timestamp as a tuple
    pub fn get_reserves(&self) -> (U256, U256, u64) {
        (
            self.reserve0.get_or_default(),
            self.reserve1.get_or_default(),
            self.block_timestamp_last.get_or_default(),
        )
    }

    pub fn get_reserve0(&self) -> U256 {
        self.reserve0.get_or_default()
    }

    pub fn get_reserve1(&self) -> U256 {
        self.reserve1.get_or_default()
    }

    pub fn get_block_timestamp_last(&self) -> u64 {
        self.block_timestamp_last.get_or_default()
    }

    pub fn get_price0_cumulative_last(&self) -> U256 {
        self.price0_cumulative_last.get_or_default()
    }

    pub fn get_price1_cumulative_last(&self) -> U256 {
        self.price1_cumulative_last.get_or_default()
    }

    /// Force balances to match reserves by sending excess tokens to recipient
    #[odra(non_reentrant)]
    pub fn skim(&mut self, to: Address) {
        let reserve0 = self.reserve0.get_or_default();
        let reserve1 = self.reserve1.get_or_default();

        let balance0 = self
            .token0_instance()
            .balance_of(&self.env().self_address());
        let balance1 = self
            .token1_instance()
            .balance_of(&self.env().self_address());

        // Transfer any excess balance (balance - reserve) to the recipient
        let amount0 = balance0 - reserve0;
        if amount0 > U256::zero() {
            self.token0_instance().transfer(&to, &(balance0 - reserve0));
        }
        let amount1 = balance1 - reserve1;
        if amount1 > U256::zero() {
            self.token1_instance().transfer(&to, &amount1);
        }

        self.env().emit_event(SkimExcess {
            to,
            amount0,
            amount1,
        });
    }

    /// Force reserves to match balances
    #[odra(non_reentrant)]
    pub fn sync(&mut self) {
        let balance0 = self
            .token0_instance()
            .balance_of(&self.env().self_address());
        let balance1 = self
            .token1_instance()
            .balance_of(&self.env().self_address());
        let reserve0 = self.reserve0.get_or_default();
        let reserve1 = self.reserve1.get_or_default();
        self._update(balance0, balance1, reserve0, reserve1);
    }

    pub fn token0(&self) -> Address {
        self.token0.get_or_revert_with(PairError::NotInitialized)
    }

    pub fn token1(&self) -> Address {
        self.token1.get_or_revert_with(PairError::NotInitialized)
    }

    pub fn get_tokens_decimals(&self) -> (u8, u8) {
        (
            self.token0_decimals
                .get_or_revert_with(PairError::NotInitialized),
            self.token1_decimals
                .get_or_revert_with(PairError::NotInitialized),
        )
    }

    // Take a closer look during code review to confirm the soundness of this function
    fn _update(&mut self, balance0: U256, balance1: U256, reserve0: U256, reserve1: U256) {
        // Get current block timestamp
        let block_timestamp = self.env().get_block_time();
        let block_timestamp_last = self.block_timestamp_last.get_or_default();

        // Calculate time elapsed (overflow is desired, so we use wrapping_sub)
        let time_elapsed = block_timestamp.wrapping_sub(block_timestamp_last);

        // Update price accumulators if time has elapsed and reserves exist
        if time_elapsed > 0 && !reserve0.is_zero() && !reserve1.is_zero() {
            // Calculate price0 = reserve1 / reserve0 (encoded as UQ112x112)
            let price0 = self._uqdiv(reserve1, reserve0);
            let price0_cumulative_last = self.price0_cumulative_last.get_or_default();
            self.price0_cumulative_last
                .set(price0_cumulative_last + (price0 * U256::from(time_elapsed)));

            // Calculate price1 = reserve0 / reserve1 (encoded as UQ112x112)
            let price1 = self._uqdiv(reserve0, reserve1);
            let price1_cumulative_last = self.price1_cumulative_last.get_or_default();
            self.price1_cumulative_last
                .set(price1_cumulative_last + (price1 * U256::from(time_elapsed)));
        }

        // Update reserves
        self.reserve0.set(balance0);
        self.reserve1.set(balance1);
        self.block_timestamp_last.set(block_timestamp);

        // Emit Sync event
        self.env().emit_event(PairSync {
            reserve0: balance0,
            reserve1: balance1,
        });
    }

    /// UQ112x112 division - equivalent to UQ112x112.encode(x).uqdiv(y)
    fn _uqdiv(&self, x: U256, y: U256) -> U256 {
        // UQ112x112 means we have 112 bits for integer part and 112 bits for fractional part
        // So we multiply by 2^112 to get the fixed-point representation
        let q112 = U256::from(2u128).pow(U256::from(112));
        (x * q112) / y
    }

    // if fee is on, mint liquidity equivalent to 1/6th of the growth in sqrt(k)
    fn _mint_fee(&mut self, reserve0: U256, reserve1: U256) -> bool {
        let fee_to = self.factory_contract().fee_to();
        let fee_on = fee_to.is_some();

        let k_last = self.k_last.get_or_default();

        if fee_on {
            if !k_last.is_zero() {
                let root_k = (reserve0 * reserve1).integer_sqrt();
                let root_k_last = k_last.integer_sqrt();
                if root_k > root_k_last {
                    let numerator = self.total_supply() * (root_k - root_k_last);
                    let denominator = root_k * 5 + root_k_last;
                    let liquidity = numerator / denominator;
                    if liquidity > U256::zero() {
                        let fee_to = fee_to.unwrap();
                        self.token.raw_mint(&fee_to, &liquidity);
                        self.env().emit_event(ProtocolFeeMinted {
                            to: fee_to,
                            liquidity,
                        })
                    }
                }
            }
        } else if k_last != U256::zero() {
            self.k_last.set(U256::zero());
        }

        fee_on
    }

    fn factory_contract(&self) -> FactoryContractRef {
        FactoryContractRef::new(
            self.env(),
            self.factory.get_or_revert_with(PairError::NotInitialized),
        )
    }

    fn token0_instance(&self) -> Cep18ContractRef {
        Cep18ContractRef::new(
            self.env(),
            self.token0.get_or_revert_with(PairError::NotInitialized),
        )
    }

    fn token1_instance(&self) -> Cep18ContractRef {
        Cep18ContractRef::new(
            self.env(),
            self.token1.get_or_revert_with(PairError::NotInitialized),
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::utils::sort_tokens;
    use crate::{
        factory::{Factory, FactoryInitArgs},
        router::{Router, RouterInitArgs},
        sample_tokens::{SampleToken, SampleTokenHostRef, SampleTokenInitArgs},
        utils::{encode_price, expand_to_18_decimals},
    };
    use odra_modules::wrapped_native::WrappedNativeToken;

    use super::*;
    use odra::host::{HostRef, NoArgs};
    use odra::{
        casper_types::U256,
        host::{Deployer, HostEnv},
    };

    struct PairEnv {
        pub odra_env: HostEnv,
        pub pair: PairHostRef,
        pub token0: SampleTokenHostRef,
        pub token1: SampleTokenHostRef,
        pub owner: Address,
        pub alice: Address,
        pub bob: Address,
    }

    fn setup(fee_on: bool) -> PairEnv {
        let env = odra_test::env();
        let owner = env.get_account(0);
        let alice = env.get_account(1);
        let bob = env.get_account(2);
        let pair_factory = PairFactory::deploy(&env, NoArgs);

        let mut factory = Factory::deploy(
            &env,
            FactoryInitArgs {
                fee_to: if fee_on { Some(bob) } else { None },
                pair_factory: pair_factory.address(),
            },
        );

        // The router is the dapp registry; the factory joins it as a registrar, so it can register
        // the pairs it creates.
        let wcspr = WrappedNativeToken::deploy(&env, NoArgs);
        let mut router = Router::deploy(
            &env,
            RouterInitArgs {
                factory: factory.address(),
                wcspr: wcspr.address(),
            },
        );
        factory.set_dapp_registry(&router.address());
        router.add_dapp_contract(&factory.address(), true);
        let token0 = SampleToken::deploy(
            &env,
            SampleTokenInitArgs {
                name: "Sample Token A".to_string(),
                symbol: "STA".to_string(),
                decimals: 18,
                initial_supply: expand_to_18_decimals(10000),
            },
        );
        let token1 = SampleToken::deploy(
            &env,
            SampleTokenInitArgs {
                name: "Sample Token B".to_string(),
                symbol: "STB".to_string(),
                decimals: 18,
                initial_supply: expand_to_18_decimals(10000),
            },
        );
        // The tests expect the tokens in the order the factory sorts them.
        let (token0, token1) = sort_tokens(token0, token1);
        let pair_address = factory.create_pair(token0.address(), token1.address());
        let pair = PairHostRef::new(pair_address, env.clone());

        PairEnv {
            odra_env: env,
            pair,
            token0,
            token1,
            owner,
            alice,
            bob,
        }
    }

    fn add_liquidity(env: &mut PairEnv, token0amount: U256, token1amount: U256) {
        env.token0.transfer(&env.pair.address(), &token0amount);
        env.token1.transfer(&env.pair.address(), &token1amount);
        env.pair.mint(env.alice);
    }

    #[test]
    fn mint() {
        let mut env = setup(true);
        let token0amount = expand_to_18_decimals(1);
        let token1amount = expand_to_18_decimals(4);

        env.token0.transfer(&env.pair.address(), &token0amount);
        env.token1.transfer(&env.pair.address(), &token1amount);

        let expected_liquidity = expand_to_18_decimals(2);

        env.pair.mint(env.alice);

        assert_eq!(env.pair.total_supply(), expected_liquidity);
        assert_eq!(
            env.pair.balance_of(&env.alice),
            expected_liquidity.saturating_sub(U256::from(MINIMUM_LIQUIDITY))
        );
        assert_eq!(env.token0.balance_of(&env.pair.address()), token0amount);
        assert_eq!(env.token1.balance_of(&env.pair.address()), token1amount);

        let reserve0 = env.pair.get_reserve0();
        let reserve1 = env.pair.get_reserve1();
        assert_eq!(reserve0, token0amount);
        assert_eq!(reserve1, token1amount);
    }

    #[test]
    fn swap_token0() {
        let mut env = setup(true);
        let token0amount = expand_to_18_decimals(5);
        let token1amount = expand_to_18_decimals(10);

        add_liquidity(&mut env, token0amount, token1amount);

        let swap_amount = expand_to_18_decimals(1);
        let expected_output_amount = U256::from(1662497915624478906_u128);

        env.token0.transfer(&env.pair.address(), &swap_amount);
        env.pair
            .swap(U256::zero(), expected_output_amount, env.owner, None);

        let reserve0 = env.pair.get_reserve0();
        let reserve1 = env.pair.get_reserve1();

        assert_eq!(reserve0, token0amount + swap_amount);
        assert_eq!(reserve1, token1amount - expected_output_amount);

        assert_eq!(
            env.token0.balance_of(&env.pair.address()),
            token0amount + swap_amount
        );
        assert_eq!(
            env.token1.balance_of(&env.pair.address()),
            token1amount - expected_output_amount
        );

        let total_supply_token0 = env.token0.total_supply();
        let total_supply_token1 = env.token1.total_supply();

        assert_eq!(
            env.token0.balance_of(&env.owner),
            total_supply_token0 - token0amount - swap_amount
        );
        assert_eq!(
            env.token1.balance_of(&env.owner),
            total_supply_token1 - token1amount + expected_output_amount
        );
    }

    #[test]
    fn swap_token1() {
        let mut env = setup(true);
        let token0amount = expand_to_18_decimals(5);
        let token1amount = expand_to_18_decimals(10);

        add_liquidity(&mut env, token0amount, token1amount);

        let swap_amount = expand_to_18_decimals(1);
        let expected_output_amount = U256::from(453305446940074565_u128);

        env.token1.transfer(&env.pair.address(), &swap_amount);
        env.pair
            .swap(expected_output_amount, U256::zero(), env.owner, None);

        let reserve0 = env.pair.get_reserve0();
        let reserve1 = env.pair.get_reserve1();

        assert_eq!(reserve0, token0amount - expected_output_amount);
        assert_eq!(reserve1, token1amount + swap_amount);

        assert_eq!(
            env.token0.balance_of(&env.pair.address()),
            token0amount - expected_output_amount
        );
        assert_eq!(
            env.token1.balance_of(&env.pair.address()),
            token1amount + swap_amount
        );

        let total_supply_token0 = env.token0.total_supply();
        let total_supply_token1 = env.token1.total_supply();

        assert_eq!(
            env.token0.balance_of(&env.owner),
            total_supply_token0 - token0amount + expected_output_amount
        );
        assert_eq!(
            env.token1.balance_of(&env.owner),
            total_supply_token1 - token1amount - swap_amount
        );
    }

    #[test]
    fn burn() {
        let mut env = setup(true);
        let token0amount = expand_to_18_decimals(3);
        let token1amount = expand_to_18_decimals(3);

        add_liquidity(&mut env, token0amount, token1amount);

        let expected_liquidity = expand_to_18_decimals(3);
        // Transfer LP tokens to pair for burning
        env.odra_env.set_caller(env.alice);
        env.pair.transfer(
            &env.pair.address(),
            &(expected_liquidity - U256::from(MINIMUM_LIQUIDITY)),
        );

        env.odra_env.set_caller(env.owner);
        let (_amount0, _amount1) = env.pair.burn(env.owner);

        assert_eq!(env.pair.balance_of(&env.owner), U256::zero());
        assert_eq!(env.pair.total_supply(), U256::from(MINIMUM_LIQUIDITY));
        assert_eq!(env.token0.balance_of(&env.pair.address()), U256::from(1000));
        assert_eq!(env.token1.balance_of(&env.pair.address()), U256::from(1000));

        let total_supply_token0 = env.token0.total_supply();
        let total_supply_token1 = env.token1.total_supply();

        assert_eq!(
            env.token0.balance_of(&env.owner),
            total_supply_token0 - U256::from(1000)
        );
        assert_eq!(
            env.token1.balance_of(&env.owner),
            total_supply_token1 - U256::from(1000)
        );
    }

    #[test]
    fn swap_test_cases() {
        // Test cases: [swapAmount, token0Amount, token1Amount, expectedOutputAmount]
        let swap_test_cases: Vec<SwapTestCase> = vec![
            (1, 5, 10, 1662497915624478906),
            (1, 10, 5, 453305446940074565),
            (2, 5, 10, 2851015155847869602),
            (2, 10, 5, 831248957812239453),
            (1, 10, 10, 906610893880149131),
            (1, 100, 100, 987158034397061298),
            (1, 1000, 1000, 996006981039903216),
        ];

        for (i, (swap_amount, token0_amount, token1_amount, expected_output)) in
            swap_test_cases.iter().enumerate()
        {
            let mut env = setup(true);
            let swap_amount = expand_to_18_decimals(*swap_amount);
            let token0amount = expand_to_18_decimals(*token0_amount);
            let token1amount = expand_to_18_decimals(*token1_amount);
            let expected_output_amount = U256::from(*expected_output);

            add_liquidity(&mut env, token0amount, token1amount);
            env.token0.transfer(&env.pair.address(), &swap_amount);

            // Try with expectedOutputAmount + 1, should fail
            let result = env.pair.try_swap(
                U256::zero(),
                expected_output_amount + U256::one(),
                env.owner,
                None,
            );
            assert!(result.is_err(), "Test case {} should fail with K error", i);

            // Should succeed with exact expectedOutputAmount
            env.pair
                .swap(U256::zero(), expected_output_amount, env.owner, None);
        }
    }

    // Type definitions for test cases
    type OptimisticTestCase = (Option<u64>, u64, u64, Option<u64>, u128);
    type SwapTestCase = (u64, u64, u64, u128);

    #[test]
    fn optimistic() {
        // Test cases: [outputAmount, token0Amount, token1Amount, inputAmount]
        // First 3 cases: given amountIn, amountOut = floor(amountIn * .997)
        // Last case: given amountOut, amountIn = ceiling(amountOut / .997)
        let optimistic_test_cases: Vec<OptimisticTestCase> = vec![
            (None, 5, 10, Some(1), 997000000000000000),
            (None, 10, 5, Some(1), 997000000000000000),
            (None, 5, 5, Some(1), 997000000000000000),
            (Some(1), 5, 5, None, 1003009027081243732),
        ];

        for (i, (output_18, token0_amount, token1_amount, input_18, amount_val)) in
            optimistic_test_cases.iter().enumerate()
        {
            let mut env = setup(true);
            let token0amount = expand_to_18_decimals(*token0_amount);
            let token1amount = expand_to_18_decimals(*token1_amount);

            let (output_amount, input_amount) = if let Some(output) = output_18 {
                (expand_to_18_decimals(*output), U256::from(*amount_val))
            } else {
                (
                    U256::from(*amount_val),
                    expand_to_18_decimals(input_18.unwrap()),
                )
            };

            add_liquidity(&mut env, token0amount, token1amount);
            env.token0.transfer(&env.pair.address(), &input_amount);

            // Try with outputAmount + 1, should fail
            let result =
                env.pair
                    .try_swap(output_amount + U256::one(), U256::zero(), env.owner, None);
            assert!(result.is_err(), "Test case {} should fail with K error", i);

            // Should succeed with exact outputAmount
            env.pair.swap(output_amount, U256::zero(), env.owner, None);
        }
    }

    #[test]
    fn fee_to_off() {
        let mut env = setup(false);
        let token0amount = expand_to_18_decimals(1000);
        let token1amount = expand_to_18_decimals(1000);

        add_liquidity(&mut env, token0amount, token1amount);

        let swap_amount = expand_to_18_decimals(1);
        let expected_output_amount = U256::from(996006981039903216_u128);
        env.token1.transfer(&env.pair.address(), &swap_amount);
        env.pair
            .swap(expected_output_amount, U256::zero(), env.owner, None);

        let expected_liquidity = expand_to_18_decimals(1000);
        env.odra_env.set_caller(env.alice);
        env.pair.transfer(
            &env.pair.address(),
            &(expected_liquidity - U256::from(MINIMUM_LIQUIDITY)),
        );

        env.odra_env.set_caller(env.owner);
        env.pair.burn(env.owner);

        assert_eq!(env.pair.total_supply(), U256::from(MINIMUM_LIQUIDITY));
    }

    #[test]
    fn fee_to_on() {
        let mut env = setup(true);

        let token0amount = expand_to_18_decimals(1000);
        let token1amount = expand_to_18_decimals(1000);

        add_liquidity(&mut env, token0amount, token1amount);

        let swap_amount = expand_to_18_decimals(1);
        let expected_output_amount = U256::from(996006981039903216_u128);
        env.token1.transfer(&env.pair.address(), &swap_amount);
        env.pair
            .swap(expected_output_amount, U256::zero(), env.owner, None);

        let expected_liquidity = expand_to_18_decimals(1000);
        env.odra_env.set_caller(env.alice);
        env.pair.transfer(
            &env.pair.address(),
            &(expected_liquidity - U256::from(MINIMUM_LIQUIDITY)),
        );

        env.odra_env.set_caller(env.owner);
        env.pair.burn(env.owner);

        // Verify total supply includes protocol fee
        assert_eq!(
            env.pair.total_supply(),
            U256::from(MINIMUM_LIQUIDITY) + U256::from(249750499251388_u128)
        );

        // Verify bob (feeTo set in setup) received the protocol fee in LP tokens
        assert_eq!(
            env.pair.balance_of(&env.bob),
            U256::from(249750499251388_u128)
        );

        // Verify token balances in pair
        // Using 1000 here instead of MINIMUM_LIQUIDITY because the amounts only happen to be equal
        // because the initial liquidity amounts were equal
        assert_eq!(
            env.token0.balance_of(&env.pair.address()),
            U256::from(1000) + U256::from(249501683697445_u128)
        );
        assert_eq!(
            env.token1.balance_of(&env.pair.address()),
            U256::from(1000) + U256::from(250000187312969_u128)
        );
    }

    #[test]
    fn price_cumulative_last() {
        let mut env = setup(true);
        let token0amount = expand_to_18_decimals(3);
        let token1amount = expand_to_18_decimals(3);

        add_liquidity(&mut env, token0amount, token1amount);

        // Get initial block timestamp
        let block_timestamp = env.pair.get_block_timestamp_last();

        // Initial price accumulators should be 0 because no time has elapsed yet
        assert_eq!(env.pair.get_price0_cumulative_last(), U256::zero());
        assert_eq!(env.pair.get_price1_cumulative_last(), U256::zero());

        // Advance time by 16 seconds (1 block in Casper) and sync
        env.odra_env.advance_block_time(16);
        env.pair.sync();

        // Calculate expected initial price (3:3 ratio = 1:1)
        let (initial_price0, initial_price1) = encode_price(token0amount, token1amount);

        // After 16 seconds with 1:1 price, accumulators should be initialPrice * 16
        assert_eq!(
            env.pair.get_price0_cumulative_last(),
            initial_price0 * U256::from(16)
        );
        assert_eq!(
            env.pair.get_price1_cumulative_last(),
            initial_price1 * U256::from(16)
        );
        assert_eq!(env.pair.get_block_timestamp_last(), block_timestamp + 16);

        // Swap to change price: add 3 token0, get 1 token1
        // New reserves will be 6 token0, 2 token1
        let swap_amount = expand_to_18_decimals(3);
        env.token0.transfer(&env.pair.address(), &swap_amount);

        // Advance to block_timestamp + 160 (10 blocks later = 160 seconds total)
        env.odra_env.advance_block_time(144); // 160 - 16 = 144 more seconds
        env.pair
            .swap(U256::zero(), expand_to_18_decimals(1), env.owner, None);

        // During the 144 seconds (from t=16 to t=160), price was still 1:1
        // So accumulators increase by initialPrice * 144
        // Total: initialPrice * 16 + initialPrice * 144 = initialPrice * 160
        assert_eq!(
            env.pair.get_price0_cumulative_last(),
            initial_price0 * U256::from(160)
        );
        assert_eq!(
            env.pair.get_price1_cumulative_last(),
            initial_price1 * U256::from(160)
        );
        assert_eq!(env.pair.get_block_timestamp_last(), block_timestamp + 160);

        // Advance to block_timestamp + 320 (another 10 blocks = 160 seconds)
        env.odra_env.advance_block_time(160);
        env.pair.sync();

        // New price after swap: 6:2 ratio
        let (new_price0, new_price1) =
            encode_price(expand_to_18_decimals(6), expand_to_18_decimals(2));

        // During the 160 seconds (from t=160 to t=320), price was 6:2
        // accumulators = (initialPrice * 160) + (newPrice * 160)
        assert_eq!(
            env.pair.get_price0_cumulative_last(),
            initial_price0 * U256::from(160) + new_price0 * U256::from(160)
        );
        assert_eq!(
            env.pair.get_price1_cumulative_last(),
            initial_price1 * U256::from(160) + new_price1 * U256::from(160)
        );
        assert_eq!(env.pair.get_block_timestamp_last(), block_timestamp + 320);
    }

    #[test]
    fn test_skim() {
        let mut env = setup(true);
        let token0amount = expand_to_18_decimals(3);
        let token1amount = expand_to_18_decimals(3);

        // Add liquidity normally
        add_liquidity(&mut env, token0amount, token1amount);

        // Get reserves
        let (reserve0, reserve1, _) = env.pair.get_reserves();
        assert_eq!(reserve0, token0amount);
        assert_eq!(reserve1, token1amount);

        // Accidentally send extra tokens to the pair contract (simulating user error)
        let extra_token0 = expand_to_18_decimals(1);
        let extra_token1 = expand_to_18_decimals(2);
        env.token0.transfer(&env.pair.address(), &extra_token0);
        env.token1.transfer(&env.pair.address(), &extra_token1);

        // Verify balances are higher than reserves
        let balance0 = env.token0.balance_of(&env.pair.address());
        let balance1 = env.token1.balance_of(&env.pair.address());
        assert_eq!(balance0, token0amount + extra_token0);
        assert_eq!(balance1, token1amount + extra_token1);

        // But reserves haven't changed
        let (reserve0_after, reserve1_after, _) = env.pair.get_reserves();
        assert_eq!(reserve0_after, reserve0);
        assert_eq!(reserve1_after, reserve1);

        // Skim the excess tokens to bob
        let bob_balance0_before = env.token0.balance_of(&env.bob);
        let bob_balance1_before = env.token1.balance_of(&env.bob);

        env.pair.skim(env.bob);

        // Bob should receive the excess
        assert_eq!(
            env.token0.balance_of(&env.bob),
            bob_balance0_before + extra_token0
        );
        assert_eq!(
            env.token1.balance_of(&env.bob),
            bob_balance1_before + extra_token1
        );

        // Pair balances should now equal reserves
        assert_eq!(env.token0.balance_of(&env.pair.address()), reserve0);
        assert_eq!(env.token1.balance_of(&env.pair.address()), reserve1);
    }

    #[test]
    fn test_get_reserves() {
        let mut env = setup(true);
        let token0amount = expand_to_18_decimals(5);
        let token1amount = expand_to_18_decimals(10);

        add_liquidity(&mut env, token0amount, token1amount);

        // Test the combined getReserves function
        let (reserve0, reserve1, timestamp) = env.pair.get_reserves();

        assert_eq!(reserve0, token0amount);
        assert_eq!(reserve1, token1amount);

        // Verify it matches individual getters
        assert_eq!(reserve0, env.pair.get_reserve0());
        assert_eq!(reserve1, env.pair.get_reserve1());
        assert_eq!(timestamp, env.pair.get_block_timestamp_last());
    }
}
