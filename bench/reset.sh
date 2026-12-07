#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Reset the Stroma test bench in one command, from the operations machine (under the shared bench lock):
# erases the bench's data and installs it again (same accounts and passwords). Same as bench/run.sh --reset --no-series.
exec "$(dirname "$0")/run.sh" --reset --no-series "$@"
