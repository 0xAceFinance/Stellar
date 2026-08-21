use super::*;

#[test]
fn register_adds_to_both_map_and_list() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    let adapter = v.adapter.clone();

    assert_eq!(f.client.protocols(), vec![&f.env, p_alpha()]);
    let info = f.client.protocol(&p_alpha());
    assert_eq!(info.adapter, adapter);
    assert!(info.enabled);
}

#[test]
fn registering_a_duplicate_key_is_rejected() {
    let f = Fixture::new();
    f.add_sep56(p_alpha(), 10_000);

    let other = f.env.register(Sep56VaultAdapter, ());
    assert_eq!(
        f.client.try_register_protocol(&p_alpha(), &other),
        Err(Ok(E::ProtocolExists))
    );
    // The original registration is untouched.
    assert_eq!(f.client.protocols().len(), 1);
}

/// Invariant I11: removing must clear the map entry and the key list together.
#[test]
fn remove_keeps_map_and_list_in_sync() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.attach_sep56(p_beta(), &v.vault);
    assert_eq!(f.client.protocols().len(), 2);

    f.client.remove_protocol(&p_alpha());

    assert_eq!(f.client.protocols(), vec![&f.env, p_beta()]);
    assert_eq!(
        f.client.try_protocol(&p_alpha()),
        Err(Ok(E::UnknownProtocol))
    );
    // The survivor is still intact.
    assert!(f.client.protocol(&p_beta()).enabled);
}

#[test]
fn removing_an_unknown_protocol_is_rejected() {
    let f = Fixture::new();
    assert_eq!(
        f.client.try_remove_protocol(&p_alpha()),
        Err(Ok(E::UnknownProtocol))
    );
}

#[test]
fn a_removed_key_can_be_registered_again() {
    let f = Fixture::new();
    f.add_sep56(p_alpha(), 10_000);
    f.client.remove_protocol(&p_alpha());

    let fresh = f.env.register(Sep56VaultAdapter, ());
    f.client.register_protocol(&p_alpha(), &fresh);

    assert_eq!(f.client.protocol(&p_alpha()).adapter, fresh);
    assert_eq!(f.client.protocols().len(), 1);
}

/// Disabling keeps the registration so an operator can stop the bleeding
/// without losing the adapter address.
#[test]
fn disabling_blocks_dispatch_but_keeps_the_entry() {
    let f = Fixture::new();
    let v = f.add_sep56(p_alpha(), 10_000);
    f.fund_user(1_000);

    f.client.set_protocol_enabled(&p_alpha(), &false);

    assert!(!f.client.protocol(&p_alpha()).enabled);
    assert_eq!(f.client.protocols().len(), 1);

    let entries = one(sep56_entry(p_alpha(), 1_000, &v, 0), &f.env);
    assert_eq!(
        f.client.try_deposit(&f.user, &entries, &FOREVER),
        Err(Ok(E::ProtocolDisabled))
    );

    // Re-enabling restores it without re-entering the address.
    f.client.set_protocol_enabled(&p_alpha(), &true);
    f.client.deposit(&f.user, &entries, &FOREVER);
}

#[test]
fn enabling_an_unknown_protocol_is_rejected() {
    let f = Fixture::new();
    assert_eq!(
        f.client.try_set_protocol_enabled(&p_alpha(), &true),
        Err(Ok(E::UnknownProtocol))
    );
}

#[test]
fn depositing_to_an_unregistered_protocol_is_rejected() {
    let f = Fixture::new();
    let out = f.out_token(&f.admin);
    f.fund_user(1_000);

    // Nothing is registered under this key, so the leg never reaches an adapter
    // and the token it names is immaterial.
    let entries = one(entry(p_alpha(), 1_000, &out, 0), &f.env);
    assert_eq!(
        f.client.try_deposit(&f.user, &entries, &FOREVER),
        Err(Ok(E::UnknownProtocol))
    );
}
