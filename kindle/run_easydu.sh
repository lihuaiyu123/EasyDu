#!/bin/sh
set -u

EASYDU_DIR="/mnt/us/easydu"
BIN_SRC="${EASYDU_DIR}/easydu"
BIN_RUN="/var/tmp/easydu"
LOG_FILE="${EASYDU_DIR}/easydu.log"

AWESOME_STOPPED="no"
VOLUMD_STOPPED="no"
PILLOW_DISABLED="no"

log() {
    echo "[$(date -u '+%Y-%m-%dT%H:%M:%SZ')] $*" >> "${LOG_FILE}"
}

cleanup() {
    rc=$?
    log "cleanup start (exit=${rc})"

    rm -f "${BIN_RUN}" 2>/dev/null || true

    if [ "${VOLUMD_STOPPED}" = "yes" ]; then
        killall -CONT volumd >/dev/null 2>&1 || true
    fi
    if [ "${AWESOME_STOPPED}" = "yes" ]; then
        killall -CONT awesome >/dev/null 2>&1 || true
    fi
    if command -v iptables >/dev/null 2>&1; then
        for subnet in 192.168.0.0/16 10.0.0.0/8 172.16.0.0/12; do
            iptables -D INPUT -i wlan0 -s "${subnet}" -p tcp --dport 2223 -m conntrack --ctstate NEW,ESTABLISHED -j ACCEPT >/dev/null 2>&1 || true
        done
        iptables -D INPUT -i wlan0 -p tcp --dport 2223 -m conntrack --ctstate NEW,ESTABLISHED -j ACCEPT >/dev/null 2>&1 || true
    fi
    if command -v lipc-set-prop >/dev/null 2>&1; then
        lipc-set-prop com.lab126.powerd preventScreenSaver 0 >/dev/null 2>&1 || true
    fi
    if [ "${PILLOW_DISABLED}" = "yes" ] && command -v lipc-set-prop >/dev/null 2>&1; then
        lipc-set-prop com.lab126.pillow disableEnablePillow enable >/dev/null 2>&1 || true
    fi
    if command -v lipc-set-prop >/dev/null 2>&1; then
        lipc-set-prop com.lab126.appmgrd start app://com.lab126.booklet.home >/dev/null 2>&1 || true
    fi

    log "cleanup done"
    exit "${rc}"
}

trap cleanup EXIT INT TERM HUP

mkdir -p "${EASYDU_DIR}"
log "=== EasyDu starting ==="

if [ ! -f "${BIN_SRC}" ]; then
    log "ERROR: missing binary ${BIN_SRC}"
    exit 1
fi

cp -f "${BIN_SRC}" "${BIN_RUN}"
chmod 755 "${BIN_RUN}"

if command -v lipc-set-prop >/dev/null 2>&1; then
    lipc-set-prop com.lab126.pillow disableEnablePillow disable >/dev/null 2>&1 && PILLOW_DISABLED="yes"
fi

if killall -STOP awesome >/dev/null 2>&1; then
    AWESOME_STOPPED="yes"
fi
if killall -STOP volumd >/dev/null 2>&1; then
    VOLUMD_STOPPED="yes"
fi

"${BIN_RUN}" >> "${LOG_FILE}" 2>&1
rc=$?
log "EasyDu binary exited with rc=${rc}"
exit "${rc}"
