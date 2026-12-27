#!/bin/sh
set -u

EASYDU_DIR="/mnt/us/easydu"
BIN_SRC="${EASYDU_DIR}/easydu"
BIN_RUN="/var/tmp/easydu"
PID_FILE="/var/tmp/easydu.pid"
LOG_FILE="${EASYDU_DIR}/easydu.log"

AWESOME_STOPPED="no"
VOLUMD_STOPPED="no"
PILLOW_DISABLED="no"
CLEANED_UP="no"

log() {
    echo "[$(date -u '+%Y-%m-%dT%H:%M:%SZ')] $*" >> "${LOG_FILE}"
}

cleanup() {
    rc=$?
    trap - EXIT INT TERM HUP
    if [ "${CLEANED_UP}" = "yes" ]; then
        exit "${rc}"
    fi
    CLEANED_UP="yes"
    log "cleanup start (exit=${rc})"

    rm -f "${BIN_RUN}" "${PID_FILE}" 2>/dev/null || true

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

mkdir -p "${EASYDU_DIR}" "${EASYDU_DIR}/dict" /mnt/us/documents/books

# Rotate log if > 1 MiB to keep storage bounded.
if [ -f "${LOG_FILE}" ]; then
    LOG_SIZE=$(wc -c < "${LOG_FILE}" 2>/dev/null || echo 0)
    if [ "${LOG_SIZE}" -gt 1048576 ]; then
        mv -f "${LOG_FILE}" "${LOG_FILE}.1" 2>/dev/null || true
    fi
fi

# Single-instance guard.
if [ -f "${PID_FILE}" ]; then
    OLD_PID=$(cat "${PID_FILE}" 2>/dev/null || echo "")
    if [ -n "${OLD_PID}" ] && kill -0 "${OLD_PID}" 2>/dev/null; then
        log "EasyDu already running (pid=${OLD_PID}), exiting"
        trap - EXIT INT TERM HUP
        exit 0
    fi
fi
echo $$ > "${PID_FILE}"

log "=== EasyDu starting ==="

if [ ! -f "${BIN_SRC}" ]; then
    log "ERROR: missing binary ${BIN_SRC}"
    exit 1
fi

if ! cp -f "${BIN_SRC}" "${BIN_RUN}"; then
    log "ERROR: failed to copy ${BIN_SRC} to ${BIN_RUN}"
    exit 1
fi
if ! chmod 755 "${BIN_RUN}"; then
    log "ERROR: failed to chmod ${BIN_RUN}"
    exit 1
fi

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
