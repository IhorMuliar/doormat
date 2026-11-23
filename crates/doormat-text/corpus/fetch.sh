#!/bin/sh
# Re-fetches the public development corpus for doormat-text into local/corpus/
# (git-ignored; none of it is committed). Then run build_jsonl.py to turn it
# into the JSON Lines file the `eval` harness reads.
#
#   sh crates/doormat-text/corpus/fetch.sh
#   python3 -I crates/doormat-text/corpus/build_jsonl.py local/corpus local/corpus.jsonl
#
# Sources (all public; licenses vary, which is why the bulk stays out of git):
#   citp/email_tracking   ~13,000 real commercial mails (2016-17 sign-ups to
#                         the top sites: welcome, confirmation, newsletters,
#                         receipts). Princeton research data release.
#   rf-peixoto/phishing_pot  real phishing mail (2022-26), every 25th sample;
#                         imitates brand notices, receipts, delivery mails.
#   stalwartlabs/mail-parser test fixtures (thirdparty, legacy, malformed).
#   ActiveCampaign/postmark-templates (MIT), mailgun/transactional-email-
#   templates (MIT), sendwithus/templates (Apache-2.0), leemunroe/responsive-
#   html-email-template (MIT): transactional templates with tables.
#   livingspec/html-email-samples (Apache-2.0): replies from Gmail, Outlook,
#                         Fastmail, Postbox with quoted text.
#   subscribe.ru archive: Russian newsletters in KOI8-R (Cyrillic coverage).
set -eu

ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
DEST="$ROOT/local/corpus"
HERE=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$DEST"
cd "$DEST"

clone() { # repo commit dir
  if [ ! -d "$3" ]; then
    git clone -q --filter=blob:none "https://github.com/$1.git" "$3"
  fi
  git -C "$3" checkout -q "$2"
}

clone ActiveCampaign/postmark-templates fa73527acb4eb59cf673a54572d213e908f1515c ActiveCampaign_postmark-templates
clone mailgun/transactional-email-templates e05e59e8c1e0fa7ffbacc7a165a609fd37c590b5 mailgun_transactional-email-templates
clone leemunroe/responsive-html-email-template 60b5b6ddf9600e4b7d7e1ef60e5a3a8f1e56e186 leemunroe_responsive-html-email-template
clone livingspec/html-email-samples 96ec6361894ce3ab7102fba8cef69e5c7f2c2fdd livingspec_html-email-samples
clone sendwithus/templates f555e49038ed9ac05a39bf7048a73616f69680ac sendwithus_templates
clone stalwartlabs/mail-parser 267239755e5a7a60c2a0c6eecb18c71dffbe7e95 stalwartlabs_mail-parser

# phishing_pot is about 1 GB; check out every 25th sample only.
if [ ! -d phishing_pot ]; then
  git clone -q --filter=blob:none --no-checkout https://github.com/rf-peixoto/phishing_pot.git phishing_pot
  (
    cd phishing_pot
    git checkout -q 78be141545ed9e56eefb857808ac78e83eb81b81 2>/dev/null || true
    git sparse-checkout init --no-cone
    { git ls-tree -r --name-only HEAD email | awk 'NR%25==0'; echo LICENSE; } > .git/info/sparse-checkout
    git checkout -q HEAD
  )
fi

# citp/email_tracking mailbox (140 MB download, about 1 GB unpacked).
if [ ! -d citp/emails ]; then
  mkdir -p citp
  curl -fL -C - -o citp/mailbox.tar.bz2 https://webtransparency.cs.princeton.edu/email_tracking/mailbox.tar.bz2
  tar -C citp -xjf citp/mailbox.tar.bz2
fi

# subscribe.ru issues. The index refuses curl, so the issue list is pinned in
# subscribe_ru_issues.txt; issues are served in KOI8-R.
mkdir -p subscribe_ru
n=0
while read -r url; do
  n=$((n + 1))
  out="subscribe_ru/$(printf '%03d' "$n").html"
  [ -s "$out" ] && continue
  curl -fsL -A "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15" \
    -o "$out" "$url" || rm -f "$out"
  sleep 1
done < "$HERE/subscribe_ru_issues.txt"

echo "corpus in $DEST"
