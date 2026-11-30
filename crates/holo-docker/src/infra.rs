//! The infra stack: the registered stack `infra`, which holds the services
//! of the infra templates, the host-wide controllers that run once per host
//! and serve every stack.

use anyhow::{Context as _, Result, bail};
use holo_config::Config;
use holo_log::done;

use crate::address::Address;
use crate::scaffold::Template;
use crate::stack::Stack;
use crate::stacks;

/// The fixed name of the infra stack.
pub(crate) const NAME: &str = "infra";

/// The stack that `holo docker new <address> --template <template>` uses for
/// an infra template: always `infra`, so an address may name no other stack.
pub(crate) fn target(address: &Address<'_>, template: Template) -> Result<&'static str> {
    match address.stack {
        None | Some(NAME) => Ok(NAME),
        Some(_) => bail!(
            "the {t} template runs once per host in the infra stack; leave out the stack: \
             `holo docker new {name} --template {t}`",
            t = template.name(),
            name = address.name
        ),
    }
}

/// The registered infra stack. When `infra` is not registered, creates
/// `<stacks_dir>/infra` as `holo stack new infra` does and registers it.
pub(crate) fn ensure(config: &mut Config) -> Result<Stack> {
    if let Some(path) = config.stacks().get(NAME) {
        return Stack::open(path).with_context(|| format!("registered stack `{NAME}`"));
    }
    let path = stacks::create(config, NAME)?;
    done!(
        "created and registered stack `{NAME}` at {} for the host-wide services",
        path.display()
    );
    Stack::open(&path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target_of(text: &str) -> Result<&'static str> {
        target(&Address::parse(text).unwrap(), Template::Caddy)
    }

    #[test]
    fn an_infra_template_goes_only_to_infra() {
        assert_eq!(target_of("caddy").unwrap(), "infra");
        assert_eq!(target_of("infra/caddy").unwrap(), "infra");
        let err = target_of("media/caddy").unwrap_err().to_string();
        assert!(
            err.contains("leave out the stack: `holo docker new caddy --template caddy`"),
            "{err}"
        );
    }
}
