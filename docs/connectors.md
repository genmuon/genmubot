# Connectors

Bots reach the owner's services through these connectors. Open Market › Apps (from the bookmark rail or the avatar menu), press Connect on a service, sign in at the vendor and pick permissions. Pasting a token is the exception, not the way in.

| ID | Service | How it connects |
|---|---|---|
| `github` | GitHub | Open Personal connectors, sign in with GitHub and select repositories for that installation. By default the OAuth relay at `github.genmubot.com` (overridable via `GENMUBOT_GITHUB_RELAY`) exchanges each authorization for its own user token |
| `notion` | Notion | The vendor's hosted MCP server. The app registers itself; sign in with PKCE |
| `cloudflare` | Cloudflare | Same as Notion. The consent page offers Minimal, Read only or Full access |
| `gmail` | Gmail (`https://mail.google.com/`, the whole mailbox so mail islands can sign in over IMAP/SMTP) | Google sign-in |
| `drive` | Google Drive (`drive`) | Google sign-in |
| `calendar` | Google Calendar (`calendar`) | Google sign-in |
| `google_play` | Google Play (`androidpublisher`) | Independent Google sign-in and an Android app package name for verification |
| `1password` | 1Password | The desktop app approves on the Mac. A service-account token is the unattended option, and the only one in a team container, whose image carries `op`. Where `op` is missing the entry says `cli_missing` and the page shows Install: nothing is installed unasked. `POST /api/connectors/1password/install` fetches the current release from 1Password's own download host into `~/.genmubot/tools` and keeps it only if its signature is 1Password's (macOS codesign team `2BUA8C4S2C`, Windows Authenticode, Linux GPG verification of `op.sig` against pinned key `3FEF9748469ADBE15DA7CA80AC2D62742012EA22`) |
| `apple` | App Store Connect | Enter the key ID and choose the `.p8` key file. Team keys also require the issuer ID |
| `google_ads` | Google Ads | Authorized Google Cloud OAuth web client, independent of Play and the office connectors |
| `x_ads` | X Ads | X Ads MCP, using a registered OAuth client with Ads API access |
| `meta_ads` | Meta Ads | Meta Ads MCP, using the supported Employee-role system user access token or a user access token |
| Every `hosted(...)` entry in `server/src/connectors/catalog.rs` | The vendor's hosted MCP server | Same as Notion. Where sign-in lives on another host, the server's own metadata (RFC 9728) says so. Each one was checked to answer the way `oauth::sign_in_of` looks: protected-resource metadata, then authorization-server metadata with a `registration_endpoint`. Servers that only take a client ID document (CIMD) or need no sign-in at all are not listed |
| `vercel`, `render`, `asana`, `slack`, `discord`, `figma`, `hubspot`, `intercom`, `square` | The vendor's API | No self-registration on offer, so paste a token made at the vendor. Discord takes a bot token, Slack a bot token (`xoxb-`), HubSpot a service key (new private apps ended 2026-10-26). Where the key takes more than one page to get, `catalog::steps` lists the way and the client shows it |

**Google requires a Google Cloud OAuth web client.** Enter its ID and secret in Genmubot. Gmail, Drive and Calendar share a sign-in. Google Play has its own sign-in in each workbench and asks for Android Publisher access. The redirect URIs to allow are shown in the app, from `redirect_uris` in `/api/bootstrap`. Enable the APIs you use, and set the consent screen to production: a test-mode client's refresh tokens expire after 7 days.

Saving a credential proves nothing. A connector shows as connected only after a real API call answers (`verify`).

It stops showing as connected when the service turns the saved sign-in away with a `401`: bots no longer see it in `connector_list`, and its page shows the refusal with Reconnect. An MCP server's token is first traded for a new one and the call asked once more, since a token can go stale before its expiry says so.

### Google Play

Enable the Google Play Developer API in Google Cloud and connect with the Google account your Play Console administrator granted access to. Enter an existing Android package name such as `com.example.app` to verify release or review access with a read-only API call. Play Console still applies its per-app permissions to every operation. Team administrators connect under Team connectors.

- Read production releases at `/applications/{packageName}/tracks/production/releases` and recent production reviews at `/applications/{packageName}/reviews`.
- Reply using `POST /applications/{packageName}/reviews/{reviewId}:reply` with `replyText`. The reply is public and requires the app's Reply to reviews permission. [Google Play reviews](https://developers.google.com/android-publisher/reply-to-reviews)
- To release a version code already uploaded to Play, create an edit with `POST /applications/{packageName}/edits`, update the track with `PUT /applications/{packageName}/edits/{editId}/tracks/{track}`, and commit it with `POST /applications/{packageName}/edits/{editId}:commit`. The account needs release permission for the target track. The connector uses the usual write approval for replies and release changes. Upload new Android App Bundles separately through CI or Play Console. [Play Console app permissions](https://developers.google.com/android-publisher/api-ref/rest/v3/grants) · [Google Play publishing tracks](https://developers.google.com/android-publisher/tracks)
- Reuse the current edit through the release flow. Creating another edit invalidates an open edit for the same Google user. Pass `changesInReviewBehavior=ERROR_IF_IN_REVIEW` in the commit query to preserve any ongoing review. [Play edits workflow](https://developers.google.com/android-publisher/edits) · [Commit a Play edit](https://developers.google.com/android-publisher/api-ref/rest/v3/edits/commit)

### App Store Connect

Enter the key ID that matches the downloaded `.p8` file. Enter an Issuer ID for a Team API key and leave it blank for an individual key. A Team key covers all apps in its App Store Connect account. An individual key inherits its user's app access and role. Use Team connectors to authorize the company workbench. Connection verification reads the accessible apps. [API key roles and authentication](https://developer.apple.com/documentation/appstoreconnectapi/creating-api-keys-for-app-store-connect-api)

- Select an uploaded build for the App Store version and submit it for review. A build still needs to be uploaded through Apple's tooling or CI. [Review submissions](https://developer.apple.com/documentation/appstoreconnectapi/review-submissions)
- For a manual release, check that the approved version is in **Pending Developer Release**. Apple lists Account Holder, Admin and App Manager as eligible roles for release options. [Apple release options](https://developer.apple.com/help/app-store-connect/manage-your-apps-availability/select-an-app-store-version-release-option/) · [Manual release request](https://developer.apple.com/documentation/appstoreconnectapi/post-v1-appstoreversionreleaserequests)
- To publish or update a reply to an App Store review, use the Customer Review Response endpoint. Apple lists Account Holder, Admin and Customer Support as eligible roles. All writes use the existing Bot approval rules. [Apple review reply permissions](https://developer.apple.com/help/app-store-connect/monitor-ratings-and-reviews/respond-to-reviews/) · [Create or update a review response](https://developer.apple.com/documentation/appstoreconnectapi/post-v1-customerreviewresponses)

### Ads

- **Google Ads.** Enable the API and request access for production accounts in the OAuth client's Google Cloud project. Sign in with an account that can access Google Ads. The connector verifies access by listing customers. For a manager account querying a client account, supply `query.login_customer_id`; Genmubot sends it as the `login-customer-id` header. GAQL search runs as a read. Campaign, ad, and budget changes on unrestricted connections use the existing write approval. [API access in Google Cloud](https://developers.google.com/google-ads/api/docs/api-policy/developer-token) · [Manager account header](https://developers.google.com/google-ads/api/rest/auth)
- **X Ads.** Configure an OAuth client for the official Ads MCP and use the callback shown by Genmubot. Use separate X apps when one X user needs one personal connection and one team connection. The Ads MCP can list accounts and report performance, and exposes campaign creation and activation as separate writes. [X Ads MCP](https://docs.x.com/x-ads-api/mcp)
- **Meta Ads.** Add the Ads MCP use case to the Meta app. Assign the ad accounts to the Employee-role system user and generate a token with `ads_mcp_management` and `ads_management`, or `ads_read` for reporting only. Save the token in the connector. The Meta Ads MCP provides performance reports and ad management. Messenger and Instagram inbox replies require a separate Messaging API authorization. [Meta Ads MCP setup](https://developers.facebook.com/documentation/ads-commerce/ads-ai-connectors/ads-mcp-server/ads-mcp-server-get-started)

Administrators connect these services from Team connectors for team Bots. A member's turn on a team Bot uses the team connector, subject to the Bot's grants and the team's restrictions. Approval is evaluated by the same rules for spends, releases, and public replies. Before production acceptance, check a real read with an approved test account for each service. Use a test campaign or existing sandbox release for a provider write where supported.

#### Ad accounts on a shared Bot

When **Ad accounts** is available, choose customers below the existing Google Ads, Meta Ads
or X Ads switch. A newly enabled connection starts with an empty selection. An existing
connection keeps its former behavior until the first selection, including **Disable all**.
Removing the last target keeps that source closed. A Google Ads customer can have one
selected login. Choosing another manager for it replaces only that customer's route.

Everyone who can chat privately with the Bot can read its selected accounts through the
team connection. Check this audience before connecting an account. A task can only use
targets from its original selection that are still granted. An older client changing another
setting leaves these choices intact.

- Ask for yesterday's spend, clicks or impressions. The tools are `google_ads_report`,
  `meta_ads_report` and `x_ads_report`. If the choice is ambiguous the Bot can ask for the
  account by name. Reports use the account's calendar and return a retrieval time, currency
  and integer millionths for costs. Missing periods are incomplete. X reports cover the
  `ALL_ON_TWITTER` placement at campaign level. Meta and X require a compatible tools
  catalog and complete structured responses. Prose and partial pages cannot grant access.
- Use `ads_campaign` to inspect a campaign or propose one change. Google Search uses a
  dedicated daily budget, manual CPC and an explicit EU political advertising declaration.
  Meta uses a supported objective and a campaign budget. X drafts use a funding instrument,
  with budgets and dates on individual line items. A new campaign starts paused or in draft.
  Enabling it is a separate action. This tool does not upload creatives.
- A change needs one approval bound to the account and operation. A bulk decision, edit,
  saved grant or automatic mode cannot approve it. A changed login, budget or status requires
  a new review. If a write cannot be verified, inspect the account before trying again.
- Restricted accounts cannot be used through generic requests, downloads or custom widget
  data sources. Hosts may expose a read-only **Team reports** widget. A viewer opens a
  fresh report under the host's current access checks. The widget carries no saved numbers
  or credentials between viewers.

#### Selected folders and service links

A host can offer **Available resources** in a Bot's existing settings. Reads use both
the Bot's selection and the requesting member's current access. A **Delivery folder**
receives a new copy after review. **Service links** accept only the formats the host
offers. Keep credentials in the member's vault. Hosts can support a draft change and
a separate publication, or a scheduled read to the original private conversation.
Personal workbenches require no such configuration.

### GitHub OAuth relay

Because a GitHub App client secret cannot be embedded in open-source client binaries, one-click GitHub sign-in defaults to `https://github.genmubot.com`. Self-hosted deployments that prefer to run their own GitHub App can point `GENMUBOT_GITHUB_RELAY` at their own OAuth exchange endpoint. [GitHub user access tokens](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-a-user-access-token-for-a-github-app) · [Installation repository access](https://docs.github.com/en/rest/apps/installations#list-repositories-accessible-to-the-user-access-token)

### PR check results and preview links in Team Bot conversations

The Team GitHub App needs repository **Checks: read** and **Actions: read** to read check names
and failed job steps. When the Bot opens a PR through the connector, the person who requested
that run can open its results in the original conversation. Opening the card reads the PR's
current head commit. Developer mode shows the check details and flags partial results.

For a public repository whose existing hosting reports GitHub Deployments, enable developer
mode, open the Team Bot's permissions, expand its authorized repositories, and choose **Preview**
for that repository. Enter the preview environment name, the exact HTTPS hostname, and the numeric
ID of the GitHub Bot that records deployments and statuses for the provider. The App needs
**Deployments: read**. The successful environment URL must include the full Git commit SHA as a
path segment and stay on the configured host. The repository, open PR, commit and requester are
verified before returning the link. The requester can open the verified preview in either mode.
A private repository requires an administrator to enable private previews for that
repository and a hosting provider that enforces viewer access. A link cannot grant access.
Closing or merging a PR retires the preview. Every click rechecks the current commit.

For websites, import the [news and banner skill](../examples/site/SKILL.md) into the assigned
Bot. Before editing, compare the affected public files to the previous approved artifact.
The included [static file checker](../examples/site/verify_site.py) accepts a canonical
HTTPS origin and explicit paths relative to an unpacked build. For example, run the following
from a trusted checkout with the previous artifact in `dist`.

```sh
python3 examples/site/verify_site.py --root dist --origin https://www.example.org \
  index.html news/index.html images/banner.webp
```

The command only reads those files. It requests directory indexes at their canonical trailing
slash URL and fails on redirects, missing files and byte differences. For dynamically rendered
pages use your host's own verification of the expected rendered content and revision.

After an authorized release, the same configured publisher can record a GitHub Deployment on
the **merge commit**, in environment `production` with `production_environment` set to true.
A successful deployment alone leaves public verification unconfirmed. Run the same check
against the deployed artifact and the public origin with `--public-commit` followed by that
full commit ID. Only after all selected files match, the checker prints
`public-readback=<40 lowercase hex digits>`. The trusted publisher can use that exact line
as the successful deployment status description. Bind the artifact and SHA in the trusted
release job. Keep that job and its publishing identity out of untrusted PR builds.

Genmubot reads this evidence on refresh in the original conversation. It checks the latest
matching deployment and its latest status, including publisher and environment. This records
a check at deployment time for the selected files. It does not monitor the whole website.
The checker has no publishing capability and needs no GitHub credentials.

## Outlook mailboxes

A mail island signs in to Outlook, Hotmail and Microsoft 365 at Microsoft, in the owner's browser: Microsoft takes no password from another app. This is not a connector. Each mailbox keeps its own Microsoft tokens in its own entry in `credentials.json`, so several can be signed in side by side, and bots get nothing more from it than from any other mailbox.

- Genmubot is a public client there, with PKCE and no secret. Its application (client) ID is `MICROSOFT_APP` in `server/src/connectors/oauth.rs`: public, and the same for everyone.
- The registration allows personal and work accounts, the redirect `http://localhost/api/oauth/callback` under "Mobile and desktop applications", and the delegated permissions `IMAP.AccessAsUser.All`, `SMTP.Send` and `offline_access`.
- Microsoft matches that redirect by the name `localhost` and ignores its port, so the browser comes back to `http://localhost:<port>/api/oauth/callback`. The desktop listener answers to that name for this one path and to nothing else under it.
- A sign-in lasts ten minutes. Only the desktop session that opened the browser can finish it, and starting again on the same mailbox ends the try before it, also one already back from Microsoft and still being checked.
- Mail is read at `outlook.office365.com:993` and sent through `smtp-mail.outlook.com:587`, both with XOAUTH2. A mailbox signs in only if both accept it, so one with SMTP sign-in turned off at Microsoft is refused with Microsoft's own reason. Exchange files what is sent in Sent Items by itself, so nothing is appended there.
- A phone cannot start it: it has no listener for Microsoft to come back to.

## A server of your own

Add MCP in Apps takes a name, an `https://` address and, if the server wants one, an API key. Genmubot then takes the first way in that works:

1. **Nothing to sign.** The server answers a bare `tools/list`, so it is connected at once.
2. **An API key.** Sent as `Authorization: Bearer`. A key the server wants inside the address works as well.
3. **A browser sign-in.** The server asks for one through its own metadata (RFC 9728), and the app registers itself and signs in with PKCE, the same as the built-in hosted servers: press Connect on its page.

Only a server that answers the bare call with `401` waits for a sign-in. One that fails any other way, because it is down or answers `500`, is kept as it was added and shown with its error: Verify again tries it again, and it connects once it answers.

Only remote servers over `https` can be added, up to 50: no `http://` address, and no local command-line (stdio) server. The address may carry a key, so it is kept with the credentials, and what clients are shown of it is only its host. A browser sign-in names the server by that address without its query. An added server follows the same rules as a built-in one from there on: a bot can use it once it is connected and the bot's `connectors` setting allows it.

Remove takes an added server away for good: its address, its key or tokens, every Always allow given for its tools, and its entry in each bot's `connectors` setting.

In the proprietary Team Edition, administrators manage shared company MCP servers and member connections separately.

## What a bot can do

| Tool | Purpose |
|---|---|
| `connector_list` | Services this bot may use, and how to call each. Asked for one it lacks, it says what is missing: not connected, not given to this Bot, or no such connector |
| `connector_request` | Call a REST API: method, path, query, body. The server fills in host and token. `files` (`{"/content": "assets/logo.png"}`) puts files from the run's folder, its tab's attachments or a team task's work folder into the body as base64 at those JSON Pointers (25 MiB in all, no links out), so a picture never passes through the model; the approval card shows the file's name, size and SHA-256 while keeping full text fields visible. On a read, `save_to` (`downloads/report.pdf`) writes the reply's raw bytes to that path in the run's writable folder (the task's `work` folder for non-admin/external team turns, or the Bot's folder/task `work` folder otherwise — never `tab_home` or `.genmubot`, folders made on the way, a file already there replaced, never through a link or out of the folder, 25 MiB at most) and returns `{status, saved, bytes, content_type}`; read-only Bots, writes and the mailbox refuse it. Without it, a reply that is a file (binary content type or not UTF-8) comes back as a short note with its type and size, not garbled text |
| `connector_tools` | List a hosted MCP server's tools |
| `connector_call` | Call one of those tools |
| `github_clone` | Clone a GitHub repository the Bot may use into its folder (a team conversation's work folder), shallow unless `full`. git gets the connector's token only in its environment, as an `http.extraHeader`, so it is in neither the clone, its remote, the Bot's environment nor the result. The server records which repository the folder came from |
| `github_push` | The approval card lists the repository, branch, author and committer identities, commits since the clone and changed files. On approval the server copies the branch into a private bare repository with no system or user config, hooks or fsmonitor. It refuses links, a `.git` file or alternates. For a clone in the Bot's folder, the server checks that a remote branch still contains the clone's starting commit and pins that branch's tip during the push. If the history is missing or the tip changes, the push stops before sending old objects. The server checks the connector and repository access again, pushes only the approved commit to the selected non-default branch without overwriting conflicting changes, and opens a PR if the card has a `title`. |

A bot sees only connected services that its own `connectors` setting allows. Paths must fall under the connector's prefixes, so a bot cannot aim a token at another host. Redirects are refused. Responses are capped at 256 KiB, or 1 MiB from an MCP server. An MCP tool gets 110 seconds to answer, inside the 120 the run's bridge gives a call; everything else gets 60.

**Reads run at once. Everything not known to be a read waits for the owner.**

- GET and HEAD are reads, plus a short list of read POSTs: GitHub GraphQL without a mutation, Calendar free/busy.
- An MCP tool that a built-in vendor's server labels `readOnlyHint: true` is a read. That label is the vendor's own word and nothing checks it: it is taken from the servers in the table above, which are the vendors' own.
- Every other MCP tool call needs the owner's approval, unless the owner gave that tool a standing yes (Always allow, below). On a server the owner added by address that is every call, whatever the server labels: anyone can run one. A read-only bot can list the tools and call the reads.
- Saving a mail attachment to Downloads is a write: read-only bots cannot request it, and other tiers wait for the owner's approval.
- 1Password is list-only: `GET /vaults`, `GET /items`. Field values are never returned.

A write creates an action and the bot gets `pending_approval`. The owner approves or rejects a card in the chat, bound to a hash of the exact request. The stored request runs once, and the result reaches the bot as a new message. That message carries the first 64 KiB of the result and says so when it cut the rest. The card's Edit lays the body's and query's values out as fields (text up to 2000 characters, numbers, yes or no; longer values and masked secrets stay as they are). Save and approve runs the changed request instead: only those values may change, never the service, method or path, and only for HTTP writes and MCP tool calls. It passes the same permission, team and repository checks as the Bot's own submission, replaces the stored request under a new hash, the start event records `edited`, and the Bot's result message lists the changed values so it knows which version ran. A mail letter is still changed in the mail panel. Actions expire after 24 hours. If the server restarts mid-execution, or the answer is lost on its way back, the action is marked unknown rather than retried. A read-only bot cannot request writes.

**Always allow is for one tool and one bot.** The card of an MCP tool call offers it beside Allow. It runs this call, and later calls of the same tool by the same bot run without a card. Nothing else gets a standing yes: REST writes and mail ask every time.

- The yes is tied to a hash of the tool's definition as the server lists it (name, description, input schema). A tool the server rewrites asks again.
- A run that another bot handed out is never offered it, and its call runs unasked only if every bot along the hand-off holds the same yes.
- A read-only bot stays refused, and islands are not affected.
- Bot settings › Permissions lists each one under Allowed tools, with Revoke. Disconnecting the service takes away every yes given for its tools, and so does saving a new key or signing in again: the account behind the tools may no longer be the one the yes was given under.

## Storage

Tokens sit in `credentials.json` beside the database, mode 0600, written atomically. The browser never receives them, and neither do bots: MCP runs through a per-run lease. Refresh happens on the server.

Disconnecting deletes the local tokens but does not revoke the grant at the vendor. GitHub and Google keep their app registration, so reconnecting is one click.

An added server is one more entry in `credentials.json`, under an id that starts with `custom-`: its name, address and key or tokens. Standing approvals are rows of `connector_grants` in the database: bot, connector, tool and the hash of the tool's definition.
