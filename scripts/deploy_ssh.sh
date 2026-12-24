#!/bin/sh
set -eu

KINDLE_HOST="${KINDLE_HOST:-192.168.0.101}"
KINDLE_PORT="${KINDLE_PORT:-2222}"
BIN_PATH="target/armv7-unknown-linux-musleabi/release/easydu"
PKG_TAR="/tmp/easydu_pkg.tar"
STAGE_DIR="/tmp/easydu_stage"

if [ ! -f "${BIN_PATH}" ]; then
    echo "ERROR: ${BIN_PATH} not found. Run cargo zigbuild first." >&2
    exit 1
fi

cleanup_local() {
    rm -rf "${STAGE_DIR}" "${PKG_TAR}"
}
trap cleanup_local EXIT

rm -rf "${STAGE_DIR}" "${PKG_TAR}"
mkdir -p "${STAGE_DIR}/easydu" "${STAGE_DIR}/documents" "${STAGE_DIR}/extensions/easydu"

cp -X "${BIN_PATH}" "${STAGE_DIR}/easydu/easydu"
cp -X "kindle/run_easydu.sh" "${STAGE_DIR}/easydu/run_easydu.sh"
cp -X "kindle/EasyDu.sh" "${STAGE_DIR}/documents/EasyDu.sh"
cp -X "kindle/kual/menu.json" "${STAGE_DIR}/extensions/easydu/menu.json"
cp -X "kindle/kual/config.xml" "${STAGE_DIR}/extensions/easydu/config.xml"

COPYFILE_DISABLE=1 tar -cf "${PKG_TAR}" -C "${STAGE_DIR}" easydu documents extensions

echo "Uploading package to Kindle (${KINDLE_HOST}:${KINDLE_PORT})..."
expect -c "
set timeout 45
spawn scp -O -o ConnectTimeout=10 -o StrictHostKeyChecking=accept-new -o PubkeyAuthentication=no -P ${KINDLE_PORT} ${PKG_TAR} root@${KINDLE_HOST}:${PKG_TAR}
expect {
    \"password:\" { send \"\r\"; exp_continue }
    timeout { puts stderr \"ERROR: scp expect timed out\"; exit 124 }
    eof
}
catch wait result
exit [lindex \$result 3]
"

echo "Extracting and verifying on Kindle..."
expect -c "
set timeout 25
spawn ssh -o ConnectTimeout=10 -o StrictHostKeyChecking=accept-new -o PubkeyAuthentication=no -p ${KINDLE_PORT} root@${KINDLE_HOST} {mkdir -p /mnt/us/easydu /mnt/us/extensions/easydu && tar -xf /tmp/easydu_pkg.tar -C /mnt/us && rm -f /tmp/easydu_pkg.tar /mnt/us/easydu/easydu.log && chmod 755 /mnt/us/easydu/easydu /mnt/us/easydu/run_easydu.sh /mnt/us/documents/EasyDu.sh && sha256sum /mnt/us/easydu/easydu /mnt/us/easydu/run_easydu.sh /mnt/us/documents/EasyDu.sh /mnt/us/extensions/easydu/menu.json /mnt/us/extensions/easydu/config.xml}
expect {
    \"password:\" { send \"\r\"; exp_continue }
    timeout { puts stderr \"ERROR: ssh expect timed out\"; exit 124 }
    eof
}
catch wait result
exit [lindex \$result 3]
"

echo "Local sha256:"
shasum -a 256 "${BIN_PATH}" kindle/run_easydu.sh kindle/EasyDu.sh kindle/kual/menu.json kindle/kual/config.xml
