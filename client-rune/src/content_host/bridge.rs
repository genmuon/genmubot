/// Events from the native content host. Mail is script-disabled. Only the host can read its
/// current selection or report an actual native right click.
#[derive(Clone, Debug, PartialEq)]
pub enum ContentEvent {
    /// Display the destination in Rune and require a fresh owner click to open it.
    ProposedLink(String),
    MailSelection(Option<String>),
    MailContext {
        at: [f32; 2],
        text: Option<String>,
    },
    Error(String),
}
