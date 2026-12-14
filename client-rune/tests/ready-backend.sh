#!/bin/sh
# Only the owned process handshake is simulated. Each test serves its own HTTP requests.
printf 'GENMUBOT_DESKTOP_READY\n'
exec cat >/dev/null
