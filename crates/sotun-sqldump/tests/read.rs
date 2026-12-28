use std::io::BufReader;

use sotun_sqldump::{Dialect, Error, Options, Summary, Table, Value, Visitor, read};

#[derive(Default)]
struct Collect {
    tables: Vec<Table>,
    rows: Vec<(String, Vec<String>, Vec<Value>)>,
}

impl Visitor for Collect {
    fn table(&mut self, t: &Table) -> Result<(), Error> {
        self.tables.push(t.clone());
        Ok(())
    }

    fn row(&mut self, table: &str, columns: &[String], values: Vec<Value>) -> Result<(), Error> {
        self.rows
            .push((table.to_string(), columns.to_vec(), values));
        Ok(())
    }
}

fn with(sql: &[u8], opts: &Options) -> Result<(Summary, Collect), Error> {
    let mut c = Collect::default();
    // A tiny buffer so every lookahead crosses a refill.
    let summary = read(BufReader::with_capacity(3, sql), opts, &mut c)?;
    Ok((summary, c))
}

fn ok(sql: &str) -> (Summary, Collect) {
    with(sql.as_bytes(), &Options::default()).expect(sql)
}

fn code(sql: &[u8]) -> &'static str {
    with(sql, &Options::default()).err().expect("an error").code
}

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

fn num(s: &str) -> Value {
    Value::Num(s.into())
}

/// The values of the single row of `INSERT INTO t (..) VALUES (<list>)` after `prefix`.
fn values(prefix: &str, list: &str) -> Vec<Value> {
    let width = list.split('|').count();
    let columns: Vec<String> = (0..width).map(|i| format!("c{i}")).collect();
    let sql = format!(
        "{prefix}\nINSERT INTO t ({}) VALUES ({});",
        columns.join(","),
        list.replace('|', ",")
    );
    ok(&sql).1.rows.remove(0).2
}

const MYSQL: &str = "SET NAMES utf8mb4;";
const SQLITE: &str = "PRAGMA foreign_keys=OFF;";

#[test]
fn mysqldump_shape() {
    let (s, c) = ok(r#"-- MySQL dump 10.13
/*M!999999\- enable the sandbox mode */
/*!40101 SET NAMES utf8mb4 */;
DROP TABLE IF EXISTS `products`;
CREATE TABLE /*!32312 IF NOT EXISTS*/ `shop`.`products` (
  `id` int(11) NOT NULL AUTO_INCREMENT,
  `name` varchar(80) DEFAULT 'a, b) c;' COMMENT 'x, y (z',
  `kind` enum('a,b','c)') DEFAULT NULL,
  `price` decimal(10,2) /*!80023 INVISIBLE */,
  PRIMARY KEY (`id`),
  UNIQUE KEY `n` (`name`(10)),
  KEY `k` (`kind`),
  FULLTEXT KEY `f` (`name`),
  SPATIAL KEY `s` (`name`),
  INDEX (`price`),
  CONSTRAINT `fk` FOREIGN KEY (`id`) REFERENCES `x` (`id`) ON DELETE CASCADE,
  CHECK ((`price` > 0) and (`id` in (1,2)))
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COMMENT='; (';
LOCK TABLES `products` WRITE;
/*!40000 ALTER TABLE `products` DISABLE KEYS */;
INSERT INTO `products` VALUES (1,'Lamp','a,b',9.50),(2,'Mug',NULL,-3e-2);
UNLOCK TABLES;
DELIMITER ;;
/*!50003 CREATE*/ /*!50003 TRIGGER t BEFORE INSERT ON products FOR EACH ROW BEGIN SET @a=1; END */;;
DELIMITER ;
INSERT IGNORE INTO `shop`.`products` (`name`,`id`) VALUES ('Pen',3) ON DUPLICATE KEY UPDATE id=id;
REPLACE INTO products (id) VALUE (4);
"#);
    assert_eq!(s.dialect, Dialect::MySql);
    assert_eq!((s.tables, s.rows), (1, 4));
    assert_eq!(c.tables[0].name, "products");
    assert_eq!(c.tables[0].columns, ["id", "name", "kind", "price"]);
    assert_eq!(
        c.rows[0].2,
        [num("1"), text("Lamp"), text("a,b"), num("9.50")]
    );
    assert_eq!(c.rows[1].2[2..], [Value::Null, num("-3e-2")]);
    assert_eq!(c.rows[2].1, ["name", "id"]);
    assert!(s.skipped == 4);
}

#[test]
fn sqlite_dump_shape() {
    let (s, c) = ok(r#"PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE IF NOT EXISTS "people" ([id] INTEGER PRIMARY KEY, "full name" TEXT, key TEXT, path TEXT);
INSERT INTO people VALUES(1,'Ann O''Neil','k','C:\new\');
INSERT INTO "people" VALUES(2,replace(replace('a\rb\n','\r',char(13)),'\n',char(10)),unistr('x\u000ay\\'),X'00ff');
DELETE FROM sqlite_sequence;
INSERT INTO sqlite_sequence VALUES('people',2);
CREATE TRIGGER tr AFTER INSERT ON people BEGIN UPDATE people SET key=CASE WHEN 1 THEN 'a' END; DELETE FROM people; END;
CREATE VIEW v AS SELECT 1;
COMMIT;
"#);
    assert_eq!(s.dialect, Dialect::Sqlite);
    assert_eq!((s.tables, s.rows), (1, 2));
    assert_eq!(c.tables[0].columns, ["id", "full name", "key", "path"]);
    assert_eq!(c.rows[0].2[1], text("Ann O'Neil"));
    assert_eq!(c.rows[0].2[3], text("C:\\new\\"));
    assert_eq!(
        c.rows[1].2[1..],
        [text("a\rb\n"), text("x\ny\\"), Value::Bytes(vec![0, 255])]
    );
}

#[test]
fn mysql_escapes() {
    let v = values(
        MYSQL,
        r#"'\n\r\t\0\Z\\\'\"\%\_\q'|'it''s'|"say ""hi"""|'two
lines'"#,
    );
    assert_eq!(v[0], text("\n\r\t\0\x1a\\'\"\\%\\_q"));
    assert_eq!(v[1], text("it's"));
    assert_eq!(v[2], text("say \"hi\""));
    assert_eq!(v[3], text("two\nlines"));
}

#[test]
fn literals() {
    let v = values(
        MYSQL,
        "_binary 'ab'|0xABCD|X'0f'|b'101'|_utf8mb4'é'|N'x'|-12|+5|1.5E+10|.5|NULL|true|FALSE|_binary 0x01|''|0x",
    );
    assert_eq!(
        v,
        [
            Value::Bytes(b"ab".to_vec()),
            Value::Bytes(vec![0xab, 0xcd]),
            Value::Bytes(vec![15]),
            Value::Bytes(vec![5]),
            text("é"),
            text("x"),
            num("-12"),
            num("5"),
            num("1.5E+10"),
            num(".5"),
            Value::Null,
            num("1"),
            num("0"),
            Value::Bytes(vec![1]),
            text(""),
            Value::Bytes(vec![]),
        ]
    );
}

#[test]
fn dialect_detection_and_override() {
    let sql = r"INSERT INTO t (a) VALUES ('x\ny');";
    let first = |prefix: &str, backslash| {
        let opts = Options {
            backslash,
            ..Options::default()
        };
        let full = format!("{prefix}\n{sql}");
        let (s, mut c) = with(full.as_bytes(), &opts).expect(&full);
        (s.dialect, c.rows.remove(0).2.remove(0))
    };
    let escaped = (Dialect::MySql, text("x\ny"));
    let plain = (Dialect::Sqlite, text("x\\ny"));
    assert_eq!(first("", None), escaped);
    assert_eq!(first("-- phpMyAdmin SQL Dump\n-- MariaDB", None), escaped);
    assert_eq!(first("CREATE TABLE `t` (a) ENGINE=X;", None), escaped);
    assert_eq!(first("-- SQLite dump", None), plain);
    assert_eq!(first(SQLITE, None), plain);
    assert_eq!(first("CREATE TABLE \"t\" (a text);", None), plain);
    // A SQLite dump written with MySQL escaping.
    assert_eq!(first(SQLITE, Some(true)), (Dialect::Sqlite, text("x\ny")));
    assert_eq!(first(MYSQL, Some(false)).1, text("x\\ny"));
}

#[test]
fn columns_come_from_create_table_or_fail() {
    assert_eq!(
        code(b"INSERT INTO t VALUES (1);"),
        "sqldump.unknown_columns"
    );
    assert_eq!(
        code(b"INSERT INTO t (a,b) VALUES (1);"),
        "sqldump.column_count"
    );
    assert_eq!(
        code(b"INSERT INTO t (a) VALUES (1,2);"),
        "sqldump.column_count"
    );
    assert_eq!(code(b"INSERT INTO t (a) SELECT 1;"), "sqldump.unsupported");
    assert_eq!(code(b"INSERT INTO t SET a=1;"), "sqldump.unsupported");
    assert_eq!(
        code(b"INSERT INTO t (a) VALUES (now());"),
        "sqldump.unsupported"
    );
    assert_eq!(code(b"SET x=1; COPY t FROM stdin;"), "sqldump.unsupported");
}

#[test]
fn errors_carry_line_and_code() {
    let e = with(
        b"SET x=1;\n\nINSERT INTO t (a)\nVALUES ('\xff');",
        &Options::default(),
    )
    .err()
    .expect("bad utf8");
    assert_eq!((e.code, e.line), ("sqldump.utf8", 4));
    assert_eq!(e.to_string(), "line 4: sqldump.utf8");
    let api: sotun_types::Error = e.into();
    assert_eq!((api.status, api.code.as_str()), (422, "sqldump.utf8"));

    struct Stop;
    impl Visitor for Stop {
        fn row(&mut self, _: &str, _: &[String], _: Vec<Value>) -> Result<(), Error> {
            Err(Error::new("app.stop"))
        }
    }
    let sql: &[u8] = b"SET x=1;\nINSERT INTO t (a) VALUES (1);";
    let e = read(sql, &Options::default(), &mut Stop).unwrap_err();
    assert_eq!((e.code, e.line), ("app.stop", 2));
}

#[test]
fn not_a_dump() {
    for (input, expected) in [
        (&b""[..], "sqldump.empty"),
        (b"  \n-- nothing\n/* here */\n", "sqldump.empty"),
        (b"<!DOCTYPE html><html>it's down</html>", "sqldump.not_sql"),
        (b"hello world;", "sqldump.not_sql"),
        (b"\x1f\x8b\x08\x00rest", "sqldump.compressed"),
        (b"PK\x03\x04rest", "sqldump.compressed"),
        (b"SQLite format 3\0rest", "sqldump.binary"),
        (b"\x00\x01\x02\x03", "sqldump.binary"),
        (b"\x89PNG\r\n", "sqldump.utf8"),
    ] {
        assert_eq!(code(input), expected, "{input:?}");
    }
    assert_eq!(ok("\u{feff}SET x=1;").0.skipped, 1);
}

#[test]
fn truncated_input() {
    for sql in [
        "INSERT INTO t (a) VALUES (1),(2)",
        "INSERT INTO t (a) VALUES ('abc",
        "INSERT INTO t (a) VALUES (NU",
        "INSERT INTO t (a) VAL",
        "CREATE TABLE t (a int,",
        "SET x=1; /* open",
        "SET x=1",
        "SE",
        "PRAGMA a; BEGIN TRANSACTION;",
        "PRAGMA a; BEGIN TRANSACTION; ROLLBACK; -- due to errors",
        "LOCK TABLES t WRITE;",
        "DELIMITER ;;\nCREATE PROCEDURE p() BEGIN END;;\n",
    ] {
        let got = code(sql.as_bytes());
        // "SE" is not yet a known verb.
        let expected = if sql == "SE" {
            "sqldump.not_sql"
        } else {
            "sqldump.truncated"
        };
        assert_eq!(got, expected, "{sql}");
    }
}

#[test]
fn memory_limit() {
    let opts = Options {
        max_statement: 200,
        ..Options::default()
    };
    let big = "x".repeat(300);
    let many = "1,".repeat(100);
    for sql in [
        format!("INSERT INTO t (a) VALUES ('{big}');"),
        format!("SET a={big};"),
        format!("INSERT INTO t (a) VALUES ({many}1);"),
        format!("CREATE TABLE t ({big} int);"),
    ] {
        let code = with(sql.as_bytes(), &opts).err().expect("too large").code;
        assert!(
            code == "sqldump.too_large" || code == "sqldump.column_count",
            "{code}"
        );
    }
    // The limit is per row, not per statement.
    let rows = format!("INSERT INTO t (a) VALUES {}(1);", "(1),".repeat(500));
    assert_eq!(with(rows.as_bytes(), &opts).expect("streams").0.rows, 501);
}

#[test]
fn nesting_is_not_recursive() {
    let deep = "(".repeat(200_000);
    assert_eq!(
        code(format!("CREATE TABLE t (a int {deep}").as_bytes()),
        "sqldump.truncated"
    );
    let calls = "replace(".repeat(100_000);
    assert_eq!(
        code(format!("INSERT INTO t (a) VALUES ({calls}").as_bytes()),
        "sqldump.unsupported"
    );
}

const SAMPLE: &[u8] = b"-- MySQL dump\n/*!40101 SET a=1 */;\nCREATE TABLE `p` (`id` int, `n` text, KEY `k` (`id`)) ENGINE=InnoDB;\nLOCK TABLES `p` WRITE;\nINSERT INTO `p` VALUES (1,'a\\'b'),(2,_binary 'z'),(-3,0xFF),(4,b'1'),(5,X'aa'),(6,replace('x\\n','\\n',char(10))),(7,unistr('\\u0041'));\nUNLOCK TABLES;\nDELIMITER ;;\nx;;\nDELIMITER ;\nPRAGMA y;\nBEGIN;\nCREATE TRIGGER t BEGIN CASE END; END;\nINSERT INTO [p] (\"id\") VALUES (\"q\");\nCOMMIT;\n";

#[test]
fn mangled_input_never_panics() {
    assert!(with(SAMPLE, &Options::default()).is_ok());
    for cut in 0..SAMPLE.len() {
        let _ = with(&SAMPLE[..cut], &Options::default());
    }
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut random = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let interesting = b"'\"`\\()[];,-/*#_.x0b\n\0\xff\x80 ";
    for _ in 0..20_000 {
        let mut sql = SAMPLE.to_vec();
        for _ in 0..1 + random(6) {
            let at = random(sql.len());
            let byte = if random(3) == 0 {
                random(256) as u8
            } else {
                interesting[random(interesting.len())]
            };
            match random(3) {
                0 => sql[at] = byte,
                1 => sql.insert(at, byte),
                _ => {
                    sql.remove(at);
                }
            }
        }
        let opts = Options {
            backslash: [None, Some(true), Some(false)][random(3)],
            max_statement: [64, 1 << 20][random(2)],
        };
        let _ = with(&sql, &opts);
    }
}

#[test]
#[ignore = "speed sanity: cargo test --release -p sotun-sqldump -- --ignored --nocapture"]
fn two_hundred_thousand_rows() {
    let mut sql = String::from("CREATE TABLE `t` (`id` int, `name` text, `price` decimal(9,2));\n");
    for batch in 0..200 {
        sql.push_str("INSERT INTO `t` VALUES ");
        for i in 0..1000 {
            let id = batch * 1000 + i;
            sql.push_str(&format!("({id},'Item number {id}, plain\\n',12.50),"));
        }
        sql.pop();
        sql.push_str(";\n");
    }
    struct Count(u64);
    impl Visitor for Count {
        fn row(&mut self, _: &str, _: &[String], _: Vec<Value>) -> Result<(), Error> {
            self.0 += 1;
            Ok(())
        }
    }
    let mut count = Count(0);
    let start = std::time::Instant::now();
    read(sql.as_bytes(), &Options::default(), &mut count).expect("reads");
    println!("{} MB in {:?}", sql.len() / 1_000_000, start.elapsed());
    assert_eq!(count.0, 200_000);
}
