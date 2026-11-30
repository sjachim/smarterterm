//! The desktop's keyring (GNOME Keyring, KWallet) through the Secret Service over D-Bus: where the
//! API key of an endpoint of the user's own is kept, for the agent helper to read
//! (`linux_compat::secret_service` in the vendored helper reads what is stored here).

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gtk::gio;
use gtk::glib::prelude::*;
use gtk::glib::{self, variant::ObjectPath};

const DESTINATION: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
/// The collection new secrets go to, whatever it is called.
const DEFAULT_COLLECTION: &str = "/org/freedesktop/secrets/aliases/default";
/// The service under which the agent helper looks for a custom model provider's key, upstream's
/// name for the resource on Windows.
pub const PROVIDER_SERVICE: &str = "IntelligentTerminal.LocalModelProvider";
/// How long the desktop's question for the keyring's password may wait.
const PROMPT_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

fn failed(what: &str) -> impl Fn(glib::Error) -> String + '_ {
    move |err| format!("{what}: {}", err.message())
}

fn call(connection: &gio::DBusConnection, path: &str, interface: &str, method: &str, parameters: glib::Variant, reply: &str) -> Result<glib::Variant, String> {
    let reply = glib::VariantTy::new(reply).map_err(|err| err.to_string())?;
    connection
        .call_sync(Some(DESTINATION), path, interface, method, Some(&parameters), Some(reply), gio::DBusCallFlags::NONE, 30_000, gio::Cancellable::NONE)
        .map_err(failed("the keyring did not answer"))
}

fn object_path(text: &str) -> Result<ObjectPath, String> {
    ObjectPath::try_from(text.to_string()).map_err(|err| err.to_string())
}

/// Answer the desktop's question (the keyring's password), if a call asked one: `Ok` once it was
/// answered, `Err` if it was cancelled or not answered in time.
fn prompt(connection: &gio::DBusConnection, prompt: &str) -> Result<(), String> {
    if prompt == "/" {
        return Ok(());
    }
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let main = glib::MainLoop::new(Some(&context), false);
            let answer: Rc<Cell<Option<bool>>> = Rc::default();
            #[allow(deprecated)]
            let subscription = connection.signal_subscribe(
                Some(DESTINATION),
                Some("org.freedesktop.Secret.Prompt"),
                Some("Completed"),
                Some(prompt),
                None,
                gio::DBusSignalFlags::NONE,
                glib::clone!(
                    #[strong]
                    answer,
                    #[strong]
                    main,
                    move |_, _, _, _, _, parameters| {
                        answer.set(Some(parameters.child_value(0).get::<bool>().unwrap_or(true)));
                        main.quit();
                    }
                ),
            );
            let asked = call(connection, prompt, "org.freedesktop.Secret.Prompt", "Prompt", ("",).to_variant(), "()");
            let timeout = glib::timeout_source_new(PROMPT_WAIT, None, glib::Priority::DEFAULT, glib::clone!(
                #[strong]
                main,
                move || {
                    main.quit();
                    glib::ControlFlow::Break
                }
            ));
            timeout.attach(Some(&context));
            if asked.is_ok() {
                main.run();
            }
            timeout.destroy();
            #[allow(deprecated)]
            connection.signal_unsubscribe(subscription);
            asked?;
            match answer.get() {
                Some(false) => Ok(()),
                Some(true) => Err("unlocking the keyring was cancelled".to_string()),
                None => Err("the keyring was not unlocked in time".to_string()),
            }
        })
        .map_err(|err| err.to_string())?
}

/// Keep `value` in the keyring as the secret with the attributes `service` and `account`,
/// labelled `label`, replacing one stored under them before. Blocks while the desktop asks for the
/// keyring's password, if it does: call it away from the main thread.
pub fn store(service: &str, account: &str, label: &str, value: &str) -> Result<(), String> {
    let connection = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).map_err(|_| "no keyring to ask (no D-Bus session)".to_string())?;
    let opened = call(&connection, SERVICE_PATH, SERVICE, "OpenSession", ("plain", "".to_variant()).to_variant(), "(vo)")
        .map_err(|_| "the desktop has no keyring (Secret Service) running".to_string())?;
    let session = opened.child_value(1).get::<ObjectPath>().ok_or("the keyring gave no session")?;
    let result = (|| {
        let unlocked = call(&connection, SERVICE_PATH, SERVICE, "Unlock", (vec![object_path(DEFAULT_COLLECTION)?],).to_variant(), "(aoo)")?;
        prompt(&connection, unlocked.child_value(1).get::<ObjectPath>().as_ref().map_or("/", |path| path.as_str()))?;
        let attributes: HashMap<String, String> = HashMap::from([("service".into(), service.into()), ("account".into(), account.into())]);
        let properties: HashMap<String, glib::Variant> = HashMap::from([
            ("org.freedesktop.Secret.Item.Label".to_string(), label.to_variant()),
            ("org.freedesktop.Secret.Item.Attributes".to_string(), attributes.to_variant()),
        ]);
        let secret = (session.clone(), Vec::<u8>::new(), value.as_bytes().to_vec(), "text/plain".to_string()).to_variant();
        // (A tuple of variants would wrap the secret in one more: the struct is put together.)
        let parameters = glib::Variant::tuple_from_iter([properties.to_variant(), secret, true.to_variant()]);
        let created = call(&connection, DEFAULT_COLLECTION, "org.freedesktop.Secret.Collection", "CreateItem", parameters, "(oo)")?;
        prompt(&connection, created.child_value(1).get::<ObjectPath>().as_ref().map_or("/", |path| path.as_str()))
    })();
    let _ = call(&connection, session.as_str(), "org.freedesktop.Secret.Session", "Close", ().to_variant(), "()");
    result
}

/// Whether the keyring has a secret with the attributes `service` and `account` (locked or not;
/// nothing is read).
pub fn has(service: &str, account: &str) -> Result<bool, String> {
    let connection = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).map_err(|_| "no keyring to ask (no D-Bus session)".to_string())?;
    let attributes: HashMap<String, String> = HashMap::from([("service".into(), service.into()), ("account".into(), account.into())]);
    let found = call(&connection, SERVICE_PATH, SERVICE, "SearchItems", (attributes,).to_variant(), "(aoao)")
        .map_err(|_| "the desktop has no keyring (Secret Service) running".to_string())?;
    let count = |at: usize| found.child_value(at).n_children();
    Ok(count(0) + count(1) > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run by `tools/secret-service-check.sh` against a private keyring, never a real one: what is
    /// stored here, the agent helper's own reader finds in the next step of that script.
    #[test]
    #[ignore = "needs a private Secret Service: tools/secret-service-check.sh"]
    fn a_key_is_stored_in_the_keyring() {
        let account = std::env::var("ST_SECRET_SERVICE_TEST").expect("run through tools/secret-service-check.sh");
        assert!(!has(PROVIDER_SERVICE, &account).unwrap());
        store(PROVIDER_SERVICE, &account, "smarterterm check", "sk-test-not-a-real-key").unwrap();
        assert!(has(PROVIDER_SERVICE, &account).unwrap());
        // Stored again, it replaces what was there.
        store(PROVIDER_SERVICE, &account, "smarterterm check", "sk-test-not-a-real-key").unwrap();
        assert!(has(PROVIDER_SERVICE, &account).unwrap());
    }
}
