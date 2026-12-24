#!/bin/sh
# Volumes costumam nascer do root: acerta o dono e só então larga os privilégios.
set -e
if [ "$(id -u)" = 0 ]; then
    chown -R vozerio:vozerio /data
    exec setpriv --reuid=vozerio --regid=vozerio --init-groups --no-new-privs vozerio-server "$@"
fi
exec vozerio-server "$@"
