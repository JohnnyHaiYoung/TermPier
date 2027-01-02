#!/bin/bash
# Disposable WSL loopback fixture. Run only under unshare -m -p -f --mount-proc.
# The parent supplies three independent test passwords on stdin.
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
install -d -m 0755 /run/sshd /run/kit
install -m 0755 "$src/usr/sbin/sshd" /run/kit/sshd
install -m 0755 "$src/$lib/libwrap.so.0.7.6" /run/kit/libwrap.so.0
cd /run/kit
export LD_LIBRARY_PATH=/run/kit
printf '%s\n' 'root:x:0:0:root:/root:/bin/sh' \
    'sshd:x:65534:65534:sshd:/run/sshd:/usr/sbin/nologin' > passwd
printf '%s\n' 'root:x:0:' 'sshd:x:65534:' > group
printf '%s\n' 'root:*:19000:0:99999:7:::' 'sshd:*:19000:0:99999:7:::' > shadow
names=(tpedge tpcore tpapp)
for i in 0 1 2; do
    who=${names[$i]}
    uid=$((24003+i))
    printf '%s:x:%s:%s:TermPier test:/run/kit/%s:/bin/sh\n' "$who" "$uid" "$uid" "$who" >> passwd
    printf '%s:x:%s:\n' "$who" "$uid" >> group
    install -d -o "$uid" -g "$uid" -m 0700 "$who"
done
python3 -c '
import crypt, sys, re
for name in ("tpedge","tpcore","tpapp"):
    token = sys.stdin.readline().strip()
    assert re.fullmatch("[a-f0-9]{48}",token)
    print(name,crypt.crypt(token,crypt.mksalt(crypt.METHOD_SHA512)),"19000:0:99999:7:::",sep=":")
' >>shadow
chmod 644 passwd group
for name in passwd group shadow; do mount --bind "$PWD/$name" "/etc/$name"; done
cat >probe <<'PROBE'
#!/bin/sh
IFS= read -r line
[ "$line" = "tpjump-ping" ] && printf 'TPJUMP_CHANNEL_OK\n'
PROBE
chmod 755 probe
read -ra ports < <(python3 -c '
import socket
s=[socket.socket() for _ in range(3)]
for sock in s: sock.bind(("127.0.0.1",0))
print(*(sock.getsockname()[1] for sock in s))')
pids=()
cleanup() {
    for pid in "${pids[@]}"; do
        kill -TERM "$pid" 2>/dev/null || true
        wait "$pid" || true
    done
}
trap cleanup EXIT
for i in 0 1 2; do
    who=${names[$i]}
    ssh-keygen -q -t ed25519 -f "host$i" -N '' -C "$who"
    cat >"config$i" <<EOF
ListenAddress 127.0.0.1
AddressFamily inet
Port ${ports[$i]}
HostKey /run/kit/host$i
PidFile /run/kit/pid$i
AllowUsers $who
PermitRootLogin no
PubkeyAuthentication no
PasswordAuthentication yes
KbdInteractiveAuthentication no
UsePAM no
AllowAgentForwarding no
AllowStreamLocalForwarding no
X11Forwarding no
PermitTunnel no
PermitUserRC no
ForceCommand /run/kit/probe
PrintMotd no
PrintLastLog no
LoginGraceTime 20
LogLevel VERBOSE
EOF
    if [[ $i == 2 ]]; then
        printf 'MaxSessions 1\nDisableForwarding yes\n' >>"config$i"
    else
        printf 'MaxSessions 0\nAllowTcpForwarding local\nPermitOpen 127.0.0.1:%s\n' "${ports[i+1]}" >>"config$i"
    fi
    /run/kit/sshd -t -f "/run/kit/config$i"
    /run/kit/sshd -D -e -f "/run/kit/config$i" 2>"log$i" &
    pids+=($!)
    for attempt in {1..50}; do [[ -s pid$i ]] && break; sleep .1; done
    [[ -s pid$i ]] && kill -0 "$!" || exit 3
done
printf 'READY'
for i in 0 1 2; do
    printf ' %s %s' "${ports[$i]}" "$(ssh-keygen -lf "host$i.pub" | awk '{print $2}')"
done
printf '\n'
read -r -t 90 stop && [[ $stop == STOP ]] || exit 4
for i in 0 1 2; do
    printf '%s connections=%s authenticated=%s sessions=%s\n' "${names[$i]}" \
        "$(grep -c 'Connection from ' "log$i" || true)" \
        "$(grep -c 'Accepted password for ' "log$i" || true)" \
        "$(grep -c 'Starting session:' "log$i" || true)"
done
