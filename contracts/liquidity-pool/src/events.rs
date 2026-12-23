use soroban_sdk::{contracttype, Address, Env};

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminProposed {
    pub admin: Address,
    pub new_admin: Address,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminSet {
    pub admin: Address,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminCancelled {
    pub admin: Address,
}

pub fn emit_admin_proposed(env: &Env, admin: &Address, new_admin: &Address) {
    env.events().publish(
        (soroban_sdk::symbol_short!("ADMINPROP"),),
        AdminProposed {
            admin: admin.clone(),
            new_admin: new_admin.clone(),
        },
    );
}

pub fn emit_admin_set(env: &Env, admin: &Address) {
    env.events().publish(
        (soroban_sdk::symbol_short!("ADMINSET"),),
        AdminSet {
            admin: admin.clone(),
        },
    );
}

pub fn emit_admin_cancelled(env: &Env, admin: &Address) {
    env.events().publish(
        (soroban_sdk::symbol_short!("ADMINCAN"),),
        AdminCancelled {
            admin: admin.clone(),
        },
    );
}
