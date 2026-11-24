//! Exact output for two drafts: a plain reply, and a Ukrainian message
//! with long names and two files. Any change to these bytes must be
//! deliberate (and checked in a real client).

mod support;

use support::*;

/// `text` with LF written as CRLF.
fn crlf(text: &str) -> Vec<u8> {
    text.replace('\n', "\r\n").into_bytes()
}

#[test]
fn plain_reply() {
    let mut d = draft();
    d.in_reply_to = Some("CAB123@mail.gmail.com".into());
    d.references = vec!["root@example.com".into()];
    d.subject = "Re: Lunch".into();
    let built = doormat_mime::build(&d).unwrap();
    assert_eq!(
        built.message_id,
        "0f1e2d3c4b5a69788796a5b4c3d2e1f0@muliar.dev"
    );
    let expected = r#"Date: Tue, 24 Nov 2026 14:05:00 +0200
From: Ihor Muliar <ihor@muliar.dev>
To: anna@example.com
Subject: Re: Lunch
Message-ID: <0f1e2d3c4b5a69788796a5b4c3d2e1f0@muliar.dev>
In-Reply-To: <CAB123@mail.gmail.com>
References: <root@example.com> <CAB123@mail.gmail.com>
MIME-Version: 1.0
Content-Type: text/plain; charset=utf-8
Content-Transfer-Encoding: quoted-printable

See you at one.

"#;
    assert_eq!(
        String::from_utf8(built.raw).unwrap(),
        String::from_utf8(crlf(expected)).unwrap()
    );
}

#[test]
fn ukrainian_with_files() {
    let mut d = draft();
    d.from = addr(Some("Ігор Муляр"), "ihor@muliar.dev");
    d.to = vec![
        addr(
            Some("Олена Коваленко-Шевченко"),
            "olena@xn--80aikifvh.xn--j1amh",
        ),
        addr(Some("Smith, John"), "john@example.com"),
        addr(None, "x@y.z"),
    ];
    d.subject = "Звіт за листопад 🍂 — фінальна версія з усіма правками та підписами".into();
    d.text = "Привіт!\nДодаю звіт. Рядок, який дуже довгий і має бути розбитий м'якими \
              переносами, бо в ньому більше сімдесяти шести символів.\n\n— Ігор"
        .into();
    d.attachments = vec![
        file(
            "Звіт за листопад 2026 (остаточний, підписаний усіма сторонами).pdf",
            b"%PDF-1.7 fake",
        ),
        file("notes.txt", b""),
    ];
    let built = doormat_mime::build(&d).unwrap();
    let expected = r#"Date: Tue, 24 Nov 2026 14:05:00 +0200
From: =?utf-8?B?0IbQs9C+0YAg0JzRg9C70Y/RgA==?= <ihor@muliar.dev>
To: =?utf-8?B?0J7Qu9C10L3QsCDQmtC+0LLQsNC70LXQvdC60L4t0KjQtdCy0Yc=?=
 =?utf-8?B?0LXQvdC60L4=?= <olena@xn--80aikifvh.xn--j1amh>, "Smith, John"
 <john@example.com>, x@y.z
Subject: =?utf-8?B?0JfQstGW0YIg0LfQsCDQu9C40YHRgtC+0L/QsNC0IPCfjYIg4oCU?=
 =?utf-8?B?INGE0ZbQvdCw0LvRjNC90LAg0LLQtdGA0YHRltGPINC3INGD0YE=?=
 =?utf-8?B?0ZbQvNCwINC/0YDQsNCy0LrQsNC80Lgg0YLQsCDQv9GW0LTQv9C4?=
 =?utf-8?B?0YHQsNC80Lg=?=
Message-ID: <0f1e2d3c4b5a69788796a5b4c3d2e1f0@muliar.dev>
MIME-Version: 1.0
Content-Type: multipart/mixed;
 boundary="=_doormat_0f1e2d3c4b5a69788796a5b4c3d2e1f0"

--=_doormat_0f1e2d3c4b5a69788796a5b4c3d2e1f0
Content-Type: text/plain; charset=utf-8
Content-Transfer-Encoding: quoted-printable

=D0=9F=D1=80=D0=B8=D0=B2=D1=96=D1=82!
=D0=94=D0=BE=D0=B4=D0=B0=D1=8E =D0=B7=D0=B2=D1=96=D1=82. =D0=A0=D1=8F=D0=B4=
=D0=BE=D0=BA, =D1=8F=D0=BA=D0=B8=D0=B9 =D0=B4=D1=83=D0=B6=D0=B5 =D0=B4=
=D0=BE=D0=B2=D0=B3=D0=B8=D0=B9 =D1=96 =D0=BC=D0=B0=D1=94 =D0=B1=D1=83=D1=82=
=D0=B8 =D1=80=D0=BE=D0=B7=D0=B1=D0=B8=D1=82=D0=B8=D0=B9 =D0=BC'=D1=8F=D0=BA=
=D0=B8=D0=BC=D0=B8 =D0=BF=D0=B5=D1=80=D0=B5=D0=BD=D0=BE=D1=81=D0=B0=D0=BC=
=D0=B8, =D0=B1=D0=BE =D0=B2 =D0=BD=D1=8C=D0=BE=D0=BC=D1=83 =D0=B1=D1=96=
=D0=BB=D1=8C=D1=88=D0=B5 =D1=81=D1=96=D0=BC=D0=B4=D0=B5=D1=81=D1=8F=D1=82=
=D0=B8 =D1=88=D0=B5=D1=81=D1=82=D0=B8 =D1=81=D0=B8=D0=BC=D0=B2=D0=BE=D0=BB=
=D1=96=D0=B2.

=E2=80=94 =D0=86=D0=B3=D0=BE=D1=80
--=_doormat_0f1e2d3c4b5a69788796a5b4c3d2e1f0
Content-Type: application/pdf;
 name="=?utf-8?B?0JfQstGW0YIg0LfQsCDQu9C40YHRgtC+0L/QsNC0IDIwMjYgKNC+?=
 =?utf-8?B?0YHRgtCw0YLQvtGH0L3QuNC5LCDQv9GW0LTQv9C40YHQsNC90Lg=?=
 =?utf-8?B?0Lkg0YPRgdGW0LzQsCDRgdGC0L7RgNC+0L3QsNC80LgpLnBkZg==?="
Content-Disposition: attachment;
 filename*0*=utf-8''%D0%97%D0%B2%D1%96%D1%82%20%D0%B7%D0%B0%20%D0%BB;
 filename*1*=%D0%B8%D1%81%D1%82%D0%BE%D0%BF%D0%B0%D0%B4%202026%20%28;
 filename*2*=%D0%BE%D1%81%D1%82%D0%B0%D1%82%D0%BE%D1%87%D0%BD%D0%B8;
 filename*3*=%D0%B9%2C%20%D0%BF%D1%96%D0%B4%D0%BF%D0%B8%D1%81%D0%B0;
 filename*4*=%D0%BD%D0%B8%D0%B9%20%D1%83%D1%81%D1%96%D0%BC%D0%B0%20;
 filename*5*=%D1%81%D1%82%D0%BE%D1%80%D0%BE%D0%BD%D0%B0%D0%BC%D0%B8;
 filename*6*=%29.pdf
Content-Transfer-Encoding: base64

JVBERi0xLjcgZmFrZQ==
--=_doormat_0f1e2d3c4b5a69788796a5b4c3d2e1f0
Content-Type: text/plain; name="notes.txt"
Content-Disposition: attachment; filename="notes.txt"
Content-Transfer-Encoding: base64


--=_doormat_0f1e2d3c4b5a69788796a5b4c3d2e1f0--
"#;
    assert_eq!(
        String::from_utf8(built.raw.clone()).unwrap(),
        String::from_utf8(crlf(expected)).unwrap()
    );
    // Deterministic: the same draft builds the same bytes.
    assert_eq!(doormat_mime::build(&d).unwrap().raw, built.raw);
}
