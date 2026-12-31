use super::{Schema, config_error, valid_name};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Extras {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) prompts: BTreeMap<String, Schema>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) resources: BTreeMap<String, Schema>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) templates: BTreeMap<String, Schema>,
}

fn prefix(template: &str) -> &str {
    template
        .split_once('{')
        .map_or(template, |(before, _)| before)
}

fn invalid(alias: &str, message: &str) -> Error {
    config_error(&format!("{alias}: {message}"))
}

fn check_prompt_name(alias: &str, name: &str) -> Result<()> {
    if !valid_name(name) {
        return Err(invalid(alias, "Invalid prompt name"));
    }
    if alias.len() + 2 + name.len() > 128 {
        return Err(invalid(alias, "Prompt name is too long"));
    }
    Ok(())
}

fn check_address(alias: &str, address: &str) -> Result<()> {
    if address.is_empty()
        || address.len() > 2048
        || address.chars().any(char::is_control)
        || !address.contains(':')
    {
        return Err(invalid(alias, "Invalid resource address"));
    }
    Ok(())
}

fn check_template(alias: &str, template: &str) -> Result<()> {
    if template.is_empty() || template.len() > 2048 || template.chars().any(char::is_control) {
        return Err(invalid(alias, "Invalid resource address pattern"));
    }
    if !prefix(template).contains(':') {
        return Err(invalid(
            alias,
            "Bloody Tools cannot tell which server owns this address pattern",
        ));
    }
    Ok(())
}

fn check_arguments(alias: &str, arguments: Option<&Value>) -> Result<()> {
    let Some(arguments) = arguments else {
        return Ok(());
    };
    let list = arguments.as_array().ok_or_else(|| {
        invalid(
            alias,
            "Prompt arguments must be a list of objects with a name",
        )
    })?;
    if !list.iter().all(|arg| {
        arg.as_object()
            .and_then(|o| o.get("name"))
            .is_some_and(Value::is_string)
    }) {
        return Err(invalid(
            alias,
            "Prompt arguments must be a list of objects with a name",
        ));
    }
    Ok(())
}

impl Extras {
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn len(&self) -> usize {
        self.prompts.len() + self.resources.len() + self.templates.len()
    }

    pub fn owns(&self, uri: &str) -> Option<usize> {
        if self.resources.contains_key(uri) {
            return Some(usize::MAX);
        }
        self.templates
            .keys()
            .map(|template| prefix(template))
            .filter(|prefix| !prefix.is_empty() && uri.starts_with(prefix))
            .map(str::len)
            .max()
    }

    pub fn clash(&self, other: &Self) -> Option<String> {
        for uri in self.resources.keys() {
            if other.resources.contains_key(uri)
                || other
                    .templates
                    .keys()
                    .any(|template| uri.starts_with(prefix(template)))
            {
                return Some(uri.clone());
            }
        }
        for uri in other.resources.keys() {
            if self
                .templates
                .keys()
                .any(|template| uri.starts_with(prefix(template)))
            {
                return Some(uri.clone());
            }
        }
        for mine in self.templates.keys() {
            for theirs in other.templates.keys() {
                let (mine_prefix, theirs_prefix) = (prefix(mine), prefix(theirs));
                if mine_prefix.starts_with(theirs_prefix) || theirs_prefix.starts_with(mine_prefix)
                {
                    return Some(if mine_prefix.len() >= theirs_prefix.len() {
                        mine.clone()
                    } else {
                        theirs.clone()
                    });
                }
            }
        }
        None
    }

    pub(super) fn validate(&self, alias: &str) -> Result<()> {
        let named = |entries: &BTreeMap<String, Schema>, key: &str| {
            entries.iter().all(|(id, entry)| entry.value()[key] == *id)
        };
        if !named(&self.prompts, "name")
            || !named(&self.resources, "uri")
            || !named(&self.templates, "uriTemplate")
        {
            return Err(invalid(alias, "Invalid prompt or resource entry"));
        }
        for (name, prompt) in &self.prompts {
            check_prompt_name(alias, name)?;
            check_arguments(alias, prompt.value().get("arguments"))?;
        }
        for uri in self.resources.keys() {
            check_address(alias, uri)?;
        }
        for template in self.templates.keys() {
            check_template(alias, template)?;
        }
        Ok(())
    }

    /// Sorts the entries a server listed by their own name. `validate` checks them afterwards.
    pub(super) fn from_lists(alias: &str, mut lists: Value) -> Result<Self> {
        let mut take = |list: &str, key: &str| {
            let mut entries = BTreeMap::new();
            let Value::Array(items) = lists[list].take() else {
                return Ok(entries);
            };
            for item in items {
                let Some(id) = item[key].as_str().map(str::to_owned) else {
                    return Err(invalid(alias, "Invalid prompt or resource entry"));
                };
                if entries.insert(id, Schema::from(item)).is_some() {
                    return Err(invalid(alias, "The same prompt or address is listed twice"));
                }
            }
            Ok(entries)
        };
        Ok(Self {
            prompts: take("prompts", "name")?,
            resources: take("resources", "uri")?,
            templates: take("templates", "uriTemplate")?,
        })
    }
}

#[cfg(test)]
fn extras(prompts: &[&str], resources: &[&str], templates: &[&str]) -> Extras {
    let map = |keys: &[&str]| {
        keys.iter()
            .map(|key| {
                (
                    (*key).to_owned(),
                    Schema::from(Value::Object(serde_json::Map::new())),
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    Extras {
        prompts: map(prompts),
        resources: map(resources),
        templates: map(templates),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owns_prefers_exact_addresses_and_the_longest_pattern() {
        let e = extras(&[], &["file:///a.txt"], &["file:///{p}", "file:///dir/{p}"]);
        assert_eq!(e.owns("file:///a.txt"), Some(usize::MAX));
        assert_eq!(e.owns("file:///dir/x"), Some("file:///dir/".len()));
        assert_eq!(e.owns("file:///other"), Some("file:///".len()));
        assert_eq!(e.owns("docs://x"), None);
        assert_eq!(e.len(), 3);
        assert!(!e.is_empty());
        assert!(Extras::default().is_empty());
    }

    #[test]
    fn clash_names_the_overlapping_address() {
        let same = extras(&[], &["file:///a.txt"], &[]);
        assert_eq!(same.clash(&same), Some("file:///a.txt".into()));
        let pattern = extras(&[], &[], &["file:///{p}"]);
        assert_eq!(
            extras(&[], &["file:///a.txt"], &[]).clash(&pattern),
            Some("file:///a.txt".into())
        );
        let nested = extras(&[], &[], &["docs://private/{p}"]);
        assert_eq!(
            extras(&[], &[], &["docs://{p}"]).clash(&nested),
            Some("docs://private/{p}".into())
        );
        assert_eq!(
            extras(&[], &["docs://a"], &[]).clash(&extras(&[], &["docs://b"], &[])),
            None
        );
    }
}
