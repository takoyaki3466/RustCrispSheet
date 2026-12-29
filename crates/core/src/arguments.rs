//! Excel が受け取る数式だけを書かせるための決まり。
//!
//! Excel は、打てない数式の入ったファイルを「壊れている」と見なして開かない。
//! 保存できなくなる前に、打ったときに理由を伝える。

use formualizer::parse::parser::ReferenceType;
use formualizer::{ASTNode, ASTNodeType};

use crate::explain::walk;
use crate::value::{ErrorKind, Value};

/// 数式の中に書ける文字の長さ（UTF-16 で数える）。
const MAX_LITERAL: usize = 255;

/// 値の数の、下限・上限・刻みと、その決まりの関数。Excel に実際に入れて調べた。
const COUNTS: &[(usize, usize, usize, &str)] = &[
    (0, 0, 1, "FALSE NA NOW PI RAND TODAY TRUE"),
    (0, 1, 1, "COLUMN ROW SHEET SHEETS"),
    (0, 5, 1, "RANDARRAY"),
    (
        1,
        1,
        1,
        "ABS ACOS ACOSH ACOT ACOTH ARABIC AREAS ASC ASIN ASINH ATAN ATANH BIN2DEC CHAR CLEAN \
         CODE COLUMNS COS COSH COT COTH COUNTBLANK CSC CSCH DATEVALUE DAY DEGREES \
         DETECTLANGUAGE ENCODEURL ERF.PRECISE ERFC ERFC.PRECISE ERROR.TYPE EVEN EXP FACT \
         FACTDOUBLE FISHER FISHERINV FORMULATEXT GAMMA GAMMALN GAMMALN.PRECISE GAUSS HEX2DEC \
         HOUR IMABS IMAGINARY IMARGUMENT IMCONJUGATE IMCOS IMCOSH IMCOT IMCSC IMCSCH IMEXP \
         IMLN IMLOG10 IMLOG2 IMREAL IMSEC IMSECH IMSIN IMSINH IMSQRT IMTAN INT ISBLANK ISERR \
         ISERROR ISEVEN ISFORMULA ISLOGICAL ISNA ISNONTEXT ISNUMBER ISODD ISOMITTED \
         ISOWEEKNUM ISREF ISTEXT LEN LENB LN LOG10 LOWER MINUTE MONTH MUNIT N NORM.S.INV \
         NORMSDIST NORMSINV NOT OCT2DEC ODD PHI PROPER RADIANS ROWS SEC SECH SECOND SIGN SIN \
         SINH SQRT SQRTPI T TAN TANH TIMEVALUE TRANSPOSE TRIM TYPE UNICHAR UNICODE UPPER \
         VALUE WEBSERVICE YEAR",
    ),
    (
        1,
        2,
        1,
        "ARRAYTOTEXT BIN2HEX BIN2OCT BYCOL BYROW CEILING.PRECISE CELL DEC2BIN DEC2HEX DEC2OCT \
         DELTA DOLLAR ERF FLOOR.PRECISE GESTEP HEX2BIN HEX2OCT HYPERLINK INDIRECT IRR \
         ISO.CEILING LEFT LEFTB LOG OCT2BIN OCT2HEX RIGHT RIGHTB ROMAN TRUNC VALUETOTEXT \
         WEEKDAY WEEKNUM",
    ),
    (1, 3, 1, "CEILING.MATH FIXED FLOOR.MATH NUMBERVALUE TOCOL TOROW TRANSLATE TRIMRANGE UNIQUE"),
    (1, 4, 1, "GROWTH LINEST LOGEST SEQUENCE SORT TREND"),
    (1, 5, 1, "IMAGE"),
    (
        2,
        2,
        1,
        "ATAN2 BESSELI BESSELJ BESSELK BESSELY BITAND BITLSHIFT BITOR BITRSHIFT BITXOR \
         CEILING CHIDIST CHIINV CHISQ.DIST.RT CHISQ.INV CHISQ.INV.RT CHISQ.TEST CHITEST \
         COMBIN COMBINA CORREL COUNTIF COVAR COVARIANCE.P COVARIANCE.S DAYS DECIMAL DOLLARDE \
         DOLLARFR EDATE EFFECT EOMONTH EXACT F.TEST FIELDVALUE FILTERXML FLOOR FREQUENCY \
         FTEST IFERROR IFNA IMDIV IMPOWER IMSUB INTERCEPT LARGE MOD MROUND NOMINAL \
         NORM.S.DIST PEARSON PERCENTILE PERCENTILE.EXC PERCENTILE.INC PERCENTOF PERMUT \
         PERMUTATIONA POWER QUARTILE QUARTILE.EXC QUARTILE.INC QUOTIENT RANDBETWEEN REPT \
         ROUND ROUNDDOWN ROUNDUP RSQ SLOPE SMALL STEYX SUMX2MY2 SUMX2PY2 SUMXMY2 T.DIST.2T \
         T.DIST.RT T.INV T.INV.2T TEXT TINV TRIMMEAN",
    ),
    (
        2,
        3,
        1,
        "AVERAGEIF BASE COMPLEX DAYS360 DROP FILTER FIND FINDB IF LOOKUP MATCH NETWORKDAYS \
         PERCENTRANK PERCENTRANK.EXC PERCENTRANK.INC RANK RANK.AVG RANK.EQ REGEXTEST SEARCH \
         SEARCHB SUMIF TAKE WORKDAY WRAPCOLS WRAPROWS XIRR YEARFRAC Z.TEST ZTEST",
    ),
    (
        2,
        4,
        1,
        "EXPAND FORECAST.ETS.SEASONALITY INDEX NETWORKDAYS.INTL REGEXEXTRACT WORKDAY.INTL \
         XMATCH",
    ),
    (2, 5, 1, "ADDRESS"),
    (2, 6, 1, "TEXTAFTER TEXTBEFORE TEXTSPLIT"),
    (
        3,
        3,
        1,
        "BINOM.INV CHISQ.DIST CONFIDENCE CONFIDENCE.NORM CONFIDENCE.T CONVERT CRITBINOM DATE \
         DATEDIF DAVERAGE DCOUNT DCOUNTA DGET DMAX DMIN DPRODUCT DSTDEV DSTDEVP DSUM DVAR \
         DVARP EXPON.DIST EXPONDIST F.DIST.RT F.INV F.INV.RT FDIST FINV FORECAST \
         FORECAST.LINEAR GAMMA.INV GAMMAINV LOGINV LOGNORM.INV LOGNORMDIST MAKEARRAY MID MIDB \
         MIRR NEGBINOMDIST NORM.INV NORMINV PDURATION POISSON POISSON.DIST REDUCE RRI SCAN \
         SLN STANDARDIZE T.DIST TBILLEQ TBILLPRICE TBILLYIELD TDIST TIME XNPV",
    ),
    (3, 4, 1, "BINOM.DIST.RANGE HLOOKUP SUBSTITUTE VLOOKUP"),
    (3, 5, 1, "BETA.INV BETADIST BETAINV FV NPER OFFSET PMT PV REGEXREPLACE"),
    (3, 6, 1, "FORECAST.ETS FORECAST.ETS.STAT RATE XLOOKUP"),
    (3, 7, 1, "FORECAST.ETS.CONFINT"),
    (3, 8, 1, "GROUPBY"),
    (
        4,
        4,
        1,
        "BINOM.DIST BINOMDIST F.DIST GAMMA.DIST GAMMADIST HYPGEOMDIST ISPMT LOGNORM.DIST \
         NEGBINOM.DIST NORM.DIST NORMDIST REPLACE REPLACEB SERIESSUM SYD T.TEST TTEST WEIBULL \
         WEIBULL.DIST",
    ),
    (4, 5, 1, "ACCRINTM DB DDB"),
    (4, 6, 1, "BETA.DIST IPMT PPMT"),
    (5, 5, 1, "HYPGEOM.DIST"),
    (6, 6, 1, "CUMIPMT CUMPRINC"),
    (6, 7, 1, "PRICE YIELD"),
    (6, 8, 1, "ACCRINT"),
    (4, 11, 1, "PIVOTBY"),
    (1, 254, 1, "CONCAT HSTACK MODE.MULT MODE.SNGL SKEW.P STDEV.P STDEV.S VAR.P VAR.S VSTACK XOR"),
    (
        1,
        255,
        1,
        "AND AVEDEV AVERAGE AVERAGEA CONCATENATE COUNT COUNTA DEVSQ GCD GEOMEAN HARMEAN \
         IMPRODUCT IMSUM KURT LCM MAX MAXA MEDIAN MIN MINA MODE MULTINOMIAL OR PRODUCT SKEW \
         STDEV STDEVA STDEVP STDEVPA SUM SUMPRODUCT SUMSQ VAR VARA VARP VARPA",
    ),
    (2, 254, 1, "CHOOSECOLS CHOOSEROWS MAP"),
    (2, 255, 1, "CHOOSE NPV SUBTOTAL"),
    (3, 254, 1, "AGGREGATE SWITCH TEXTJOIN"),
    (2, 254, 2, "COUNTIFS IFS"),
    (3, 253, 2, "MAXIFS MINIFS SORTBY"),
    (3, 255, 2, "AVERAGEIFS SUMIFS"),
];

/// 値の数の決まりがある、Excel の関数。
pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    COUNTS.iter().flat_map(|(.., names)| names.split_whitespace())
}

/// 値の数の、下限・上限・刻み。決まりを持っていない関数は `None`。
#[cfg(test)]
pub(crate) fn count(name: &str) -> Option<(usize, usize, usize)> {
    let known = |(.., names): &&(usize, usize, usize, &str)| names.split(' ').any(|n| n == name);
    COUNTS.iter().find(known).map(|(least, most, step, _)| (*least, *most, *step))
}

/// Excel が受け取らない所があれば、その理由。
pub(crate) fn refused(tree: &ASTNode) -> Option<String> {
    let mut reason = None;
    walk(tree, &mut |node| {
        if reason.is_none() {
            reason = refused_node(node);
        }
    });
    reason
}

fn refused_node(node: &ASTNode) -> Option<String> {
    match &node.node_type {
        ASTNodeType::Function { name, args } => {
            let name = name.to_ascii_uppercase();
            wrong_count(&name, args.len())
        }
        ASTNodeType::Literal(value) => match Value::from(value.clone()) {
            Value::Number(number) if !number.is_finite() => Some("数が大きすぎます".to_owned()),
            Value::Text(text) if text.encode_utf16().count() > MAX_LITERAL => Some(
                "数式の中の文字は 255 文字までです。長い文字は、別のセルに書いて参照してください"
                    .to_owned(),
            ),
            Value::Error(kind) if !can_be_typed(kind) => {
                Some(format!("「{kind}」は、数式の中に直接は書けません"))
            }
            _ => None,
        },
        ASTNodeType::Reference { reference: ReferenceType::NamedRange(name), .. }
            if is_row_column(name) =>
        {
            Some(format!("「{name}」は名前に使えません。R と C は、行と列を表す決まりの文字です"))
        }
        _ => None,
    }
}

fn wrong_count(name: &str, count: usize) -> Option<String> {
    let known = |(.., names): &&(usize, usize, usize, &str)| names.split(' ').any(|n| n == name);
    let (least, most, step, _) = COUNTS.iter().find(known)?;
    let fits = (*least..=*most).contains(&count) && (count - least).is_multiple_of(*step);
    if fits || (name == "SORTBY" && count == 2) {
        return None;
    }
    let wanted = match (*least, *most) {
        (0, 0) => "値を渡しません".to_owned(),
        (least, most) if least == most => format!("値を {least} 個渡します"),
        (least, most) if most >= 253 => {
            let pairs = if *step == 2 { "。後ろの2つずつは組にします" } else { "" };
            format!("値を {least} 個以上渡します{pairs}")
        }
        (least, most) => format!("値を {least}〜{most} 個渡します"),
    };
    Some(format!("「{name}」には、{wanted}（今は {count} 個）"))
}

fn can_be_typed(kind: ErrorKind) -> bool {
    let known = ["#NULL!", "#DIV/0!", "#VALUE!", "#REF!", "#NAME?", "#NUM!", "#N/A"];
    known.contains(&kind.to_string().as_str())
}

/// 「R1C1」のような、行と列の番号による書き方。
fn is_row_column(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    match (name.strip_prefix('R'), name.strip_prefix('C')) {
        (Some(rest), _) => match rest.split_once('C') {
            Some((row, column)) => digits(row) && digits(column),
            None => digits(rest),
        },
        (_, Some(rest)) => digits(rest),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas_excel_cannot_open_are_refused() {
        let refused = |text: &str| refused(&formualizer::parse::parser::parse(text).unwrap());
        for text in [
            "=IF()",
            "=PI(1)",
            "=1+VLOOKUP(1,A1:B2)",
            "=SUMIFS(A1:A2,B1:B2)",
            "=R",
            "=RC",
            "=R1C1",
            "=#SPILL!",
            "=1E400",
            "=SORTBY(A1:A2,B1:B2,1,C1:C2)",
            "=IFS(A1,1,A2)",
        ] {
            assert!(refused(text).is_some(), "{text}");
        }
        for text in [
            "=IF(A1,1)",
            "=TODAY()",
            "=SUM(1,2,3)",
            "=R1",
            "=C2",
            "=RATE1",
            "=#REF!",
            "=#N/A",
            "=SUMIFS(A1:A2,B1:B2,1)",
            "=IF(1,,)",
            "=未定義",
            "=FOO()",
            "=SORTBY(A1:A2,B1:B2)",
            "=LET(a,1,a)",
            "=LAMBDA(x,x)(1)",
            "=CONCAT(\"a\")",
        ] {
            assert_eq!(refused(text), None, "{text}");
        }
        let long = format!("=\"{}\"", "あ".repeat(256));
        assert!(refused(&long).is_some());
        assert_eq!(refused("=IF()").unwrap(), "「IF」には、値を 2〜3 個渡します（今は 0 個）");
    }
}
