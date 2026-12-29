# Attachments

Any file type, up to 25 MiB each and 10 per message. A message may carry files and no text.

An upload is the raw body of `POST /api/bots/:id/attachments?filename=&request_id=`. The file lands in the bot's workspace at `.genmubot/attachments/<id>/<filename>`, which Git ignores, so every engine can open it with its own tools. Filenames cannot hold paths or control characters.

A file stays a draft until a message carries it. Drafts appear in the composer and survive reloads. Removing a draft deletes it; a sent file is kept and can be downloaded from the library. Retrying a message reuses its original files and quoted context. An already sent file can be attached to another message for the same bot; its content stays immutable and cannot be attached to a different bot.

The model does not receive the bytes. The prompt lists filename, path and size, labelled as data rather than instructions. The whole prompt must fit 32,000 bytes; longer messages are refused, never cut.

A `request_id` makes a lost-response retry safe: the same name and content return the same file, and different content is 409. Sending works the same way.

Limits are in `server/src/attachments.rs`.

Mail attachments a Bot saves (`POST /{account}/messages/{id}/attachments/{n}/save`) go to the same `.genmubot/attachments/<id>/<filename>` in the Bot's own workspace, so its engine can read them and `files` can send them on. When the owner saves from the mail widget they still go to Downloads (a team member's `svc/downloads/`). A read-only Claude Bot may also read the owner's shared projects folder, as read-only Codex already could; neither may write there.
