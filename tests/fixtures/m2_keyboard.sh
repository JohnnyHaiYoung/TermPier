#!/bin/bash
# Disposable WSL loopback fixture. Run only under unshare -m -p -f --mount-proc.
# The parent supplies two independently generated test answers on stdin.
set -euo pipefail
[[ $EUID == 0 && $$ == 1 && $(findmnt -n -o PROPAGATION /) == private ]] || exit 2
umask 077
src=./.tmp/m0-openssh/root
lib=usr/lib/x86_64-linux-gnu
# Reuse only the Ubuntu package binaries already staged for M0.
printf '%s  %s\n' \
  3551d74a16938504e4199c75ec05a1633700e2bd2dbde9e257cefe31df7c648a "$src/usr/sbin/sshd" \
  456205069deb75173c7e10c5658d7539bf55eb2f45c55aa1510c4316a1688531 "$src/$lib/libwrap.so.0.7.6" |
  sha256sum --check --status
mount -t tmpfs -o size=16m,mode=0755 tmpfs /run
mount -t tmpfs -o size=4m,mode=0755 tmpfs /var/log
touch /run/utmp /var/log/wtmp /var/log/lastlog
install -d -m 0755 /run/sshd /run/kit /run/kit/pam
install -m 0755 "$src/usr/sbin/sshd" /run/kit/sshd
install -m 0755 "$src/$lib/libwrap.so.0.7.6" /run/kit/libwrap.so.0
cd /run/kit
export LD_LIBRARY_PATH=/run/kit
printf '%s\n' 'root:x:0:0:root:/root:/bin/sh' \
    'sshd:x:65534:65534:sshd:/run/sshd:/usr/sbin/nologin' \
    'tpki:x:24003:24003:TermPier test:/run/kit/home:/bin/sh' > passwd
printf '%s\n' 'root:x:0:' 'sshd:x:65534:' 'tpki:x:24003:' > group
printf '%s\n' 'root:*:19000:0:99999:7:::' 'sshd:*:19000:0:99999:7:::' \
    'tpki:*:19000:0:99999:7:::' > shadow
chmod 644 passwd group
install -d -o 24003 -g 24003 -m 0700 home
for name in passwd group shadow; do mount --bind "$PWD/$name" "/etc/$name"; done
# Each PAM module validates its own answer without reusing the first one.
python3 -c '
import crypt, dbm.ndbm, sys, re
assert dbm.ndbm.library == "Berkeley DB"
for name in ("first", "second"):
    token = sys.stdin.readline().strip()
    assert re.fullmatch("[a-f0-9]{48}", token)
    with dbm.ndbm.open(name, "n", 0o600) as db:
        db[b"tpki"] = crypt.crypt(token, crypt.mksalt(crypt.METHOD_SHA512)).encode()
'
cat >pam/sshd <<'PAM'
auth requisite pam_userdb.so db=/run/kit/first crypt=crypt
auth requisite pam_userdb.so db=/run/kit/second crypt=crypt
account required pam_permit.so
session required pam_permit.so
PAM
mount --bind /run/kit/pam /etc/pam.d
cat >probe <<'PROBE'
#!/bin/sh
IFS= read -r line
[ "$line" = "tpki-ping" ] && printf 'TPKI_CHANNEL_OK\n'
PROBE
chmod 755 probe
ssh-keygen -q -t ed25519 -f host -N '' -C tpki
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
cat >config <<EOF
ListenAddress 127.0.0.1
AddressFamily inet
Port $port
HostKey /run/kit/host
PidFile /run/kit/pid
AllowUsers tpki
PermitRootLogin no
PubkeyAuthentication no
PasswordAuthentication no
KbdInteractiveAuthentication yes
UsePAM yes
DisableForwarding yes
PermitUserRC no
ForceCommand /run/kit/probe
PrintMotd no
PrintLastLog no
LoginGraceTime 20
MaxSessions 1
LogLevel VERBOSE
EOF
/run/kit/sshd -t -f /run/kit/config
/run/kit/sshd -D -e -f /run/kit/config &
pid=$!
trap 'kill -TERM "$pid" 2>/dev/null || true; wait "$pid" || true' EXIT
for attempt in {1..50}; do
    if [[ -s pid ]]; then break; fi
    sleep .1
done
[[ -s pid ]] && kill -0 "$pid" || exit 3
printf 'READY %s %s\n' "$port" "$(ssh-keygen -lf host.pub | awk '{print $2}')"
read -r -t 90 stop && [[ $stop == STOP ]]
