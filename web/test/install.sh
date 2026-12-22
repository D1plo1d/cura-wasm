#!/bin/bash
# Installs the browsers for the tests in CI. Downloads there hang now and then, so it gives up on one and tries again.
cd "$(dirname "$0")/.."
npm install --no-audit --no-fund
[ "$(uname)" = Linux ] || exec npx playwright install chromium webkit
for i in 1 2 3 4; do
    timeout 240 npx playwright install --with-deps chromium webkit && exit
    sudo pkill -9 apt-get
    sleep 5
    sudo dpkg --configure -a
done
exit 1
