#!/bin/sh
# Volumes are usually created owned by root: fix the owner and only then drop privileges.
set -e
if [ "$(id -u)" = 0 ]; then
    chown -R vozerio:vozerio /data
    exec setpriv --reuid=vozerio --regid=vozerio --init-groups --no-new-privs vozerio-server "$@"
fi
exec vozerio-server "$@"
