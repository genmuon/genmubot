//! XDG desktop entries have two escaping layers: string values, then Exec arguments.
use super::{MAX_REGISTRATION_BYTES, Registration};

const HEADER: &str = "[Desktop Entry]\nType=Application\nName=Genmubot\nTerminal=false\nExec=";

fn quote(argument: &str) -> String {
    let mut quoted = String::from("\"");
    for ch in argument.chars() {
        match ch {
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '$' | '`' => {
                quoted.push_str(r"\\");
                quoted.push(ch);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

pub(super) fn entry_bytes(registration: &Registration) -> Result<Vec<u8>, String> {
    // The desktop entry specification forbids '=' in the program path, even when quoted.
    if registration.executable.contains('=') {
        return Err("The XDG startup executable path cannot contain '='.".into());
    }
    let command = registration
        .arguments()
        .iter()
        .map(|arg| quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let entry = format!("{HEADER}{command}\n");
    if entry.len() > MAX_REGISTRATION_BYTES {
        return Err("The XDG startup entry is too long.".into());
    }
    Ok(entry.into_bytes())
}

// Accept only the format we write, including doubled literal '%' characters.
fn decode(argument: &str) -> Option<String> {
    let mut chars = argument.chars();
    let mut value = String::new();
    while let Some(ch) = chars.next() {
        value.push(match ch {
            '\\' if chars.next()? == '\\' => match chars.next()? {
                '\\' if chars.next()? == '\\' => '\\',
                escaped @ ('"' | '$' | '`') => escaped,
                _ => return None,
            },
            '%' if chars.next()? == '%' => '%',
            '\\' | '"' | '$' | '`' | '%' => return None,
            _ => ch,
        });
    }
    Some(value)
}

pub(super) fn owns_entry(bytes: &[u8], registration: &Registration) -> bool {
    let Some(command) = std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| text.strip_prefix(HEADER))
        .and_then(|exec| exec.strip_prefix('"'))
        .and_then(|exec| exec.strip_suffix("\"\n"))
    else {
        return false;
    };
    // An embedded quote is always escaped, so this separator only occurs between arguments.
    command
        .split("\" \"")
        .map(decode)
        .collect::<Option<Vec<_>>>()
        .is_some_and(|arguments| {
            registration.owns_arguments(&arguments) && !arguments[0].contains('=')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_preserves_literal_paths_and_rejects_modified_commands() {
        let registration = Registration::from_validated(
            r#"/tmp/工作 "home" & %f \ $a `z`"#.into(),
            "/opt/My App/Genmubot".into(),
            52801,
        );
        let bytes = entry_bytes(&registration).unwrap();
        let entry = std::str::from_utf8(&bytes).unwrap();
        assert_eq!(
            entry,
            concat!(
                "[Desktop Entry]\nType=Application\nName=Genmubot\nTerminal=false\n",
                r#"Exec="/opt/My App/Genmubot" "--rune-home" "/tmp/工作 \\"home\\" & %%f \\\\ \\$a \\`z\\`" "--rune-port" "52801" "--rune-background""#,
                "\n",
            )
        );
        assert!(owns_entry(&bytes, &registration));
        for altered in [
            entry.replace("%%f", "%f"),
            entry.replace("工作", "other"),
            entry.replace("52801", "4317"),
            entry.replace("--rune-background", "--rune-background\" \"--extra"),
            entry.replace("My App", "My=App"),
            format!("{entry}Hidden=true\n"),
        ] {
            assert!(!owns_entry(altered.as_bytes(), &registration), "{altered}");
        }
    }
}
