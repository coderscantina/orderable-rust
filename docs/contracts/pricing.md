# Pricing contract

Owns the exact arithmetic, tax policies, discount rules, quote invariants, refund allocation math, quote diff semantics and `serde` wire format for `orderable`. Code and tests follow this document.

## Money, currency and rates

### Currency

- `code`: exactly three ASCII uppercase letters stored inline as `[u8; 3]` (for example `"EUR"`, `"USD"`, `"JPY"`, `"BHD"`). Lowercase or any other input returns `Err(Error::InvalidCurrency)`; there is no canonicalization.
- `exponent`: `u8` in `0..=4`. Values above `4` return `Err(Error::InvalidCurrency)`.
- `Currency` and `Money` are `Copy`.
- No embedded ISO currency table in v0.1. The consumer supplies `Currency::new("EUR", 2)`.
- Public API: `Currency::new(code, exponent) -> Result<Currency, Error>`, `code() -> &str`, `exponent() -> u8`. Derives `Eq` and `Hash`. `Display` prints the code (`EUR`) and `Debug` shows the code as text.
- Serde: `{"code":"EUR","exponent":2}`. Deserializing goes through `Currency::new`, so lowercase codes and exponents above `4` fail. Unknown fields are rejected.

### Money

- Stored as `minor: i64` paired with `currency: Currency`.
- Every binary operation (`checked_add`, `checked_sub`, `try_cmp`) checks `self.currency == other.currency` and returns `Err(Error::CurrencyMismatch)` on mismatch.
- Arithmetic uses checked `i64` / `i128` operations and returns `Err(Error::Overflow)` on overflow. Never panics, never wraps, never accepts floats.
- Public API: `const new(minor, currency)`, `const minor() -> i64`, `const currency() -> Currency`, `checked_add(Money)`, `checked_sub(Money)`, `checked_mul(i64)`, `try_cmp(Money) -> Result<Ordering, Error>`, `require_currency(Currency) -> Result<Money, Error>` (returns the amount unchanged when the currency matches, else `CurrencyMismatch`), `const is_zero()`, `const is_negative()`. Derives `Eq` and `Hash`. There is no `PartialOrd`: comparing amounts goes through `try_cmp` so a currency mismatch is an error, not an answer.
- Serde: `{"minor":1250,"currency":{"code":"EUR","exponent":2}}` with `minor` as a JSON integer. Unknown fields are rejected.

### Rate

- Represents an exact non-negative decimal fraction (for example `0.2` for 20%, `0.0925` for 9.25%).
- Stored internally as normalized `(mantissa: u64, scale: u8)` with no trailing fractional zeros (`"0.200"` normalizes to `"0.2"`, `"0.00"` normalizes to `"0"`).
- The normalized mantissa must be below `10^18` and the scale at most `18` (after the `percent` shift), otherwise `Err(Error::InvalidRate)`. This keeps `base * mantissa` and `10^scale + mantissa` inside `i128` for any `i64` base.
- Constructors:
  - `Rate::parse("0.0925")`: exact fraction.
  - `Rate::percent("9.25")`: shifts decimal two places left (`"9.25"` -> `0.0925`).
- Input grammar: ASCII digits with optional single `.` followed by one or more ASCII digits (`/^\d+(\.\d+)?$/`). Rejects negative signs (`"-5"`), scientific notation (`"1e3"`), commas (`"0,2"`), leading/trailing whitespace and empty strings with `Err(Error::InvalidRate)`.
- `Display` formats the normalized decimal string (never scientific notation).
- `is_zero()` reports a zero rate. `Rate` implements `Ord` by numeric value across scales (`0.2 == 0.20`, `0.0925 < 0.1`) and derives `Hash`. The mantissa and scale are crate-internal.
- Serde: the normalized decimal string (`"0.0925"`), parsed back through `Rate::parse`. JSON numbers are rejected.
- `Rate` itself has no upper bound. Discounts reject rates above `1` (see [Discount](#discount)); tax rules accept any rate, and a tax that exceeds its portion's charged gross fails the quote invariants.

## Errors

`Error` is a fieldless enum (`Debug`, `Clone`, `PartialEq`, `Eq`, `Display`, `std::error::Error`, no serde, `#[non_exhaustive]`: adding a variant is a compatible change, so consumers matching it need a wildcard arm). Every pricing, money, rate, tax, quote and refund failure returns one of:

| Variant | Returned when |
| --- | --- |
| `CurrencyMismatch` | Two amounts in one operation, or any line, tax split, cap or discount amount, use a currency other than the quote's. Checked before the sign of an amount. |
| `InvalidCurrency` | A code is not three ASCII uppercase letters, or the exponent is above `4`. |
| `InvalidRate` | A rate string breaks the grammar or the precision limits. |
| `Overflow` | An intermediate overflows `i128` or a result does not fit `i64`. |
| `InvalidAllocation` | Crate-internal allocation input is negative, or a positive total has all-zero weights. |
| `InvalidTaxPolicy` | Empty rule list, empty or duplicate tax id in one policy, empty, duplicate or `"untaxed"` portion key, or a `SplitBases` policy with no positive weight for a positive gross. |
| `ConflictingTaxRule` | One tax id appears with two different rates or methods in one quote. |
| `InvalidLine` | A line has an empty key. |
| `DuplicateLineKey` | Two lines share a key. |
| `InvalidQuantity` | A line quantity is `0`. |
| `NegativeAmount` | A unit gross, cap, split share, untaxed amount or fixed discount is negative. |
| `InvalidDiscount` | A discount has an empty key, a percent above `1`, or a `Lines` target naming a line that does not exist. |
| `DuplicateDiscountKey` | Two discounts share a key. |
| `QuoteInvariant` | A quote breaks an invariant, for example taxes above a portion's charged gross. |
| `InvalidRefund` | A refund request or history names an unknown line, a request repeats a line, or a request asks for quantity `0`. |
| `OverRefund` | A request asks for more than the line's remaining quantity, or the history already exceeds a line's quantity. |

`quote()` validates every line (in order) before any discount, and reports the first failure.

## Exact arithmetic

All intermediate products use `i128` (returning `Err(Error::Overflow)` if an intermediate overflows `i128` or a final result does not fit in `i64`).

### Half-up rounding (away from zero)

For numerator `n: i128` and positive denominator `d: i128`:

- Let `q = n.abs() / d` and `r = n.abs() % d`.
- If `r * 2 >= d`, round magnitude up to `q + 1`, else `q`.
- Restore the sign of `n`.

Exact formulas for a base `b: i128` and rate `(m, s)` where `scale_pow = 10_i128.pow(s)`:

- **Percent** (`b * rate`): `round_half_up(b * m, scale_pow)`.
- **Extract** (`b - b / (1 + rate)` = `b * rate / (1 + rate)`): `round_half_up(b * m, scale_pow + m)`.

Both formulas are exact in integer arithmetic with zero intermediate truncation error.

A fractional base `b = share * paid / unit` (used by split-base taxes, see [Pre-tax portion allocation and tax rounding](#pre-tax-portion-allocation-and-tax-rounding)) rounds once, never twice:

- **Percent**: `round_half_up(share * paid * m, unit * scale_pow)`.
- **Extract**: `round_half_up(share * paid * m, unit * (scale_pow + m))`.
- A zero `unit` gives `0`. The engine evaluates these without overflow for any `i64` inputs by first splitting `share * paid` by `unit` and the whole part times `m` by the denominator.

### Largest-remainder allocation

`Money::allocate(self, weights: &[i64]) -> Result<Vec<Money>, Error>` exposes it for callers that split a price by shares, with ties to the earlier weight ([decision 0015](../decisions/0015-public-allocation-and-refund-tax-bases.md)). Crate-internal `allocate<K: Ord>(total: i64, weights: &[(K, i64)]) -> Result<Vec<i64>, Error>`, returning one share per weight in input order (the engine passes `&str` keys):

- Requires `total >= 0` and every `weight >= 0`.
- Let `sum = sum(weights)` in `i128`.
- If `sum == 0`: if `total == 0`, every share is `0`; otherwise return `Err(Error::InvalidAllocation)`.
- For each entry `(key, weight)`:
  - `product = (total as i128) * (weight as i128)`
  - `floor_share = product / sum`
  - `remainder = product % sum`
- Let `leftover = total - sum(floor_share)`.
- Sort indices by `remainder` descending, breaking ties by `key` ascending (byte/lexicographical `Ord` on `&str`, matching `strcmp`).
- Add `1` minor unit to the first `leftover` entries.
- Invariant: `sum(shares) == total`, every share `>= 0`, deterministic regardless of input ordering.

## Tax policies

### TaxRule and TaxMethod

- `TaxMethod`:
  - `Extract`: tax included in gross base (`base * r / (1 + r)`).
  - `Percent`: tax computed as a percentage of base (`base * r`).
- `TaxRule`:
  - `id: String` (non-empty stable identifier, for example `"vat_20"`, `"vat_10"`, `"pis"`). Used to group tax totals across lines; two rules with the same rate and different `id` never merge.
  - `rate: Rate`.
  - `method: TaxMethod`.
  - `label: String` (display metadata only, never used in arithmetic or equality grouping).

### Closed TaxPolicy enum

1. **`Inclusive(TaxRule)`** (`policy = "inclusive"`):
   - Single portion `"gross"` equal to the line gross.
   - Applies the rule once to the portion's discounted gross (sequence `1`).
2. **`OriginalBase(Vec<TaxRule>)`** (`policy = "original_base"`):
   - Requires non-empty rules.
   - Single portion `"gross"`.
   - Each rule applies independently to the same original discounted gross (sequence `1..=n`). Covers Brazil (for example 9.25% + 5% on gross).
3. **`OrderedRemaining(Vec<TaxRule>)`** (`policy = "ordered_remaining"`):
   - Requires non-empty rules.
   - Single portion `"gross"`.
   - Rules run in order (sequence `1..=n`); each rule's base is `remaining`, and after computing `tax_i`, `remaining -= tax_i`. Covers Georgia (extract VAT, then profit tax on remainder).
4. **`SplitBases { untaxed: Money, portions: Vec<SplitPortion> }`** (`policy = "split_bases"`):
   - Each `SplitPortion` has `key: String`, `share: Money` (`>= 0`, same currency), and `rule: TaxRule`.
   - `untaxed >= 0` in the same currency. Portion keys must be non-empty, unique, and must not equal `"untaxed"`.
   - At least one of `untaxed > 0` or a portion with `share > 0` is required when line gross `> 0`.
   - The `share` values plus `untaxed` define a reference price. Any gross amount (unit or line) is split across portion keys (and `"untaxed"` when `untaxed > 0`) via `allocate(gross, weights)`.
   - The `"untaxed"` portion produces zero tax components. Each named portion applies its `TaxRule` (sequence `1`).
   - Portions appear on the line in declared order, followed by `"untaxed"` last and only when `untaxed > 0`. A named portion with `share == 0` still appears, with zero amounts and zero-amount tax components.
   - A positive gross where every weight is `0` returns `Err(Error::InvalidTaxPolicy)`. A zero gross with all-zero weights prices to zero portions.
   - Covers the first consumer's split VAT (multiple VAT shares plus untaxed remainder inside one tour price).

Every `TaxRule::id` must be non-empty, and one policy's rule list must not repeat an id (`OriginalBase([vat, vat])` would double one tax base in `tax_totals()`). Both return `Err(Error::InvalidTaxPolicy)`. Across lines, the same id may repeat as long as its rate and method agree.

`TaxPolicy::kind() -> TaxPolicyKind` returns the fieldless kind. `TaxComponent::base` is the summed base the rule was applied to across all units of the portion (in `Rounding::PerUnit`, the per-unit bases times their unit counts). A `SplitBases` portion in `Rounding::PerUnit` reports its `charged_gross` as the base, since its per-seat bases are fractions.

For every portion: `net = charged_gross - sum(tax_components.amount)`. If `sum(tax_components.amount) > charged_gross`, return `Err(Error::QuoteInvariant)`. For an extracting `SplitBases` portion this is only reachable with rates far above 100%, where the per-seat taxes of the exact fractional bases can round past the whole-cent `charged_gross`.

## Line inputs and discounts

### Line

- `key: String`: non-empty, unique within the quote.
- `quantity: u32`: must be `>= 1`. (Group tours pass `quantity = 1` with the slot price.)
- `unit_gross: Money`: must be `>= 0`, matching the quote currency.
- `tax: TaxPolicy`: validated against the quote currency.
- `discount_base_cap: Option<Money>`: optional per-unit deductible cap (`>= 0`, same currency). When `Some(cap)`, the maximum discountable gross per unit is `min(unit_gross, cap)`, and per line is `min(unit_gross, cap) * quantity`. Caps **both** percent and fixed discounts (see [decision 0004](../decisions/0004-discount-stacking-caps-and-rounding-scope.md)).
- Errors: empty key `InvalidLine`, repeated key `DuplicateLineKey`, `quantity == 0` `InvalidQuantity`, negative `unit_gross` or cap `NegativeAmount`, foreign currency `CurrencyMismatch`. `unit_gross * quantity` above `i64::MAX` returns `Overflow`.
- `quote()` with no lines returns a valid zero quote.

### Discount

- `key: String`: non-empty, unique within the discounts slice.
- `kind: DiscountKind`:
  - `Percent(Rate)`: rate must be `<= 1` (`100%`).
  - `Fixed(Money)`: amount must be `>= 0`, matching quote currency.
- `target: DiscountTarget`: `All` or `Lines(Vec<String>)`. Every key in `Lines` must name a line of the quote. `Lines(vec![])` is valid and targets nothing.
- `stacks: bool`: when `false`, skips any line that already received a positive discount from an earlier discount in the list. When `true`, applies to remaining eligible value on targeted lines.
- Errors: empty key, percent above `1` or an unknown target line `InvalidDiscount`; repeated key `DuplicateDiscountKey`; negative fixed amount `NegativeAmount`; foreign currency `CurrencyMismatch`.
- `Fixed` discounts use the same allocation in both rounding scopes; only `Percent` changes with `Rounding`.

### Discount calculation and rounding scope

Discounts are processed in declared order. For each line, track:
- `remaining_gross`: starts at `unit_gross * quantity`.
- `remaining_cap`: starts at `min(unit_gross, cap) * quantity` (or `remaining_gross` if uncapped).
- The line's current eligible value is `eligible = min(remaining_gross, remaining_cap)`.

A percent discount on an amount `b` is `percent_off(b) = b - round_half_up(b * (10^s - m), 10^s)`: the discounted price rounds half up, so the discount rounds down at an exact half minor unit (`144.05` at 10% off is `129.65`, `14.40` off), matching V1. Since the rate is at most `1`, the discount never exceeds `b`. With a `discount_base_cap`, `b` is the capped eligible value.

For each discount:

1. Select lines where `eligible > 0`, targeted by `discount.target`, and (`discount.stacks` or the line has not yet received a positive discount).
2. Compute discount shares per selected line:
   - **`DiscountKind::Fixed(amount)`**:
     - `total_eligible = sum(eligible)` across selected lines.
     - `applied = min(amount.minor, total_eligible)`.
     - Allocate `applied` across selected lines weighted by each line's `eligible` via `allocate()`.
   - **`DiscountKind::Percent(rate)` in `Rounding::PerLine`**:
     - `total_eligible = sum(eligible)` across selected lines.
     - `applied = percent_off(total_eligible)`.
     - Allocate `applied` across selected lines weighted by each line's `eligible` via `allocate()`.
   - **`DiscountKind::Percent(rate)` in `Rounding::PerUnit`**:
     - Computed per unit on each selected line so `quantity * discounted_unit_price` matches the displayed per-seat price (first consumer parity).
     - For a selected line with `quantity = q`:
       - Spread `eligible` evenly over `q` units: `low = eligible / q`, `high_count = eligible % q` units at `low + 1`, and `q - high_count` units at `low`. (When no prior uneven fixed discount touched the line, `high_count == 0` and every unit has identical eligible base `min(unit_gross, cap)`.)
       - `unit_off_low = percent_off(low)`
       - `unit_off_high = percent_off(low + 1)` (if `high_count > 0`)
       - `line_off = unit_off_low * (q - high_count) + unit_off_high * high_count`.
3. For each line with `share > 0`, decrement `remaining_gross -= share`, `remaining_cap -= share`, and record `LineDiscount { key, amount }` (`key` is the discount's key). A zero share records nothing, so a line's `discounts` only lists positive amounts, in discount order.

### Pre-tax portion allocation and tax rounding

For each line:

1. Compute undiscounted portion gross amounts:
   - In `Rounding::PerUnit`: split `unit_gross` via `tax.split(unit_gross)`, then multiply each portion by `quantity`.
   - In `Rounding::PerLine`: split `unit_gross * quantity` via `tax.split(line_gross)`.
   - Assert `sum(portions) == line_gross`.
2. Allocate `line_discount_total` across those portions via `allocate(line_discount_total, portions)`.
3. For each portion, `charged = portion_gross - portion_discount`.
4. Compute tax components on `charged`:
   - In `Rounding::PerLine`: apply the policy directly to `charged`.
   - In `Rounding::PerUnit`, every policy except `SplitBases`: spread `charged` evenly across `quantity` units (`low = charged / q`, `high_count = charged % q` at `low + 1`), compute tax for `low` multiplied by `(q - high_count)` plus tax for `low + 1` multiplied by `high_count`, summing matching components. Only two tax computations ever run regardless of quantity.
   - In `Rounding::PerUnit` with `SplitBases`: each unit's tax comes from the exact fraction of the discounted unit price that the portion holds, not from the whole-cent `charged`. With `u = unit_gross`, `s` the portion's share of `u` from step 1 (before multiplying by `quantity`) and the line discount `D` spread over seats (`low = D / q`, `high_count = D % q` seats at `low + 1`), a seat with discount `d` has the base `s * (u - d) / u`, rounded once per seat with the fractional formulas in [Exact arithmetic](#exact-arithmetic). The portion's tax is the low seat's tax times `(q - high_count)` plus the high seat's tax times `high_count`, so two computations run per rule whatever the quantity. `charged_gross` and `discount` stay the whole-cent values from steps 2 and 3, and the component `base` is `charged_gross`. This matches V1, which scales each tax source by `discounted / full` (decision 0004).

## Quote invariants and tax totals

Every `Quote` guarantees on construction and deserialization:

- `schema_version == 1`.
- `lines` have unique non-empty keys.
- Every monetary field shares `quote.currency`.
- For each `Portion`: `charged_gross >= 0`, `discount >= 0`, `tax_total == sum(taxes.amount)`, `net == charged_gross - tax_total >= 0`.
- For each `QuoteLine`: `quantity >= 1`, `total == sum(portions.charged_gross)`, `discount_total == sum(discounts.amount) == sum(portions.discount)`, `tax_total == sum(portions.tax_total)`, `net == sum(portions.net)`.
- For `Quote`: `total == sum(lines.total)`, `discount_total == sum(lines.discount_total)`, `tax_total == sum(lines.tax_total)`, `net == sum(lines.net)`.
- Each `TaxComponent` is `{ id, policy: TaxPolicyKind, rate, base, method, sequence, amount, label }`. `TaxPolicyKind` is the fieldless kind of the line's policy (`Inclusive`, `OriginalBase`, `OrderedRemaining`, `SplitBases`; serialized snake_case).
- No two components share an `id` with a different `rate` or `method`. `quote()` and `Quote` deserialization return `Err(Error::ConflictingTaxRule)` otherwise.
- Within one line: portion keys are non-empty and unique, discount keys are unique and every discount amount is `>= 0`. Within one portion: tax ids are non-empty and unique, `sequence >= 1`, `0 <= base <= charged_gross` and `amount >= 0`. These keep `tax_totals()` infallible.
- Output amounts (`Quote`, `QuoteLine`, `Portion`, `LineDiscount`, `TaxComponent`, `TaxSummary`) are stored as `i64` minor units of the quote currency, and their accessors return `Money` in the quote currency (`Quote::currency()`). Each line, portion, discount, tax component and tax summary carries the quote currency for this; the wire format holds it once on `Quote`. `QuoteLine::quantity()` stays `u32`. Output fields are private; only `quote()` and `Quote` deserialization build a `Quote`.
- `quote.tax_totals() -> Vec<TaxSummary>` is infallible. It groups all `TaxComponent` entries across all lines and portions by `TaxComponent::id` (sorted by `id`), summing `base` and `amount`, carrying `rate`, `method` and the first `label` in line and portion order. Distinct IDs with identical rates remain separate rows.

## Quote diffing

`diff(previous: &Quote, current: &Quote) -> Vec<QuoteChange>` compares two quotes deterministically and returns a sorted list of structured changes by path:

- `CurrencyChanged { previous, current }`
- `RoundingChanged { previous, current }`
- `TotalChanged { previous, current }`
- `LineAdded { line_key, total }`
- `LineRemoved { line_key, total }`
- `LineChanged { line_key, path, previous: Option<i64>, current: Option<i64> }` (covering `quantity`, `total`, `discount.<key>`, `portion.<key>.charged_gross`, `portion.<key>.discount`, `portion.<key>.tax.<id>`). Values are a count for `quantity` and minor units in the quote currency otherwise; `None` means the discount, portion or tax is absent on that side. Change values stay `i64` in Rust and JSON, unlike the `Money` accessors on `Quote`, since `quantity` is a count and the two quotes may differ in currency.

An empty `Vec` means no currency, rounding, amount, quantity or discount changed. Labels, rates, methods, sequences, tax policy kinds, tax bases and the order of lines and portions are not compared; use `==` for full equality.

Ordering:

- `CurrencyChanged`, then `RoundingChanged`, then `TotalChanged`, each only when the value differs.
- Then lines by `line_key` ascending (byte order), across both quotes. A key on one side only gives `LineAdded` or `LineRemoved`; a key on both sides gives zero or more `LineChanged`.
- Within one line: `discount.<key>`, then `portion.<key>.charged_gross`, `portion.<key>.discount` and `portion.<key>.tax.<id>` (portion keys ascending, and within one portion in that field order with tax ids ascending), then `quantity`, then `total`. For ordinary keys this equals plain string order of `path`; keys containing bytes below `.` (such as `-`) can sort differently, and the order stays deterministic either way.
- Paths are compared as structured keys, so discount, portion and tax keys that contain dots never collide.

A discount, portion or tax present on one side only reports `None` on the other. A portion present on one side only reports its `charged_gross`, its `discount` and each of its taxes, all with `None` on the missing side.

Serde: `QuoteChange` is internally tagged by `"kind"` with snake_case variant names and the field names above. Unknown fields are rejected. For example:

```json
{"kind":"line_changed","line_key":"tour-1","path":"portion.standard.tax.vat_20","previous":900,"current":null}
{"kind":"total_changed","previous":12000,"current":10800}
{"kind":"currency_changed","previous":{"code":"EUR","exponent":2},"current":{"code":"USD","exponent":2}}
```

## Refund and partial-capture allocation

`allocate_refund(quote: &Quote, already_refunded: &[RefundLine], request: &[RefundLine]) -> Result<AllocationPlan, Error>` computes exact gross, net and per-tax-id amounts for a full or partial refund by line quantity against a frozen `Quote`. Partial capture by dropped lines uses the same function. `RefundLine` is `{ line_key: String, quantity: u32 }`; `already_refunded` is every line previously refunded or dropped.

- Validation: for a line with quantity `q`, let `K` be the total quantity in `already_refunded` for that line and `k` the requested quantity. Unknown keys, duplicate keys in `request`, and `k == 0` return `Err(Error::InvalidRefund)`. `K + k > q` returns `Err(Error::OverRefund)`.
- Math: for any frozen amount `a`, define `cum(a, n) = round_half_up(a * n, q)`. For each portion, the refunded gross is `cum(charged_gross, K + k) - cum(charged_gross, K)` (the portion's gross after discount, what was paid) and the refunded amount of each tax component is `cum(amount, K + k) - cum(amount, K)`. Refunded portion net is refunded gross minus refunded tax. Line and plan totals are sums. An even split refunds even amounts: one of three 100.00 seats refunds exactly 100.00 gross.
- `AllocationPlan` holds `lines: Vec<RefundedLine { line_key, quantity, gross, net, tax_total }>`, the plan totals `gross`, `net` and `tax_total`, and `tax_totals: Vec<RefundTaxTotal { id, base, amount }>` sorted by id. Accessors: `lines() -> &[RefundedLine]`, `gross()`, `net()`, `tax_total()`, `tax_totals() -> &[RefundTaxTotal]`. `RefundTaxTotal` has private fields with `id() -> &str`, `base() -> Money` (the refunded base of the tax, stepped like the amount) and `amount() -> Money`, and derives `Debug`, `Clone`, `PartialEq` and `Eq`. Every amount in the plan, on `RefundedLine` and on `RefundTaxTotal` is `Money` in the quote currency.
- Input handling:
  - Unknown keys in `already_refunded` also return `InvalidRefund`. Repeated entries there are summed as history, and zero-quantity history entries are allowed. History that already exceeds any line's quantity returns `OverRefund`, whether or not that line is requested.
  - An empty `request` returns a plan with no lines, zero totals and empty `tax_totals`.
  - `RefundedLine`s follow quote line order, not request order.
  - `tax_totals` lists every tax id that appears on a refunded line, including ids whose step amount is `0`.
- `RefundLine`, `RefundedLine`, `RefundTaxTotal` and `AllocationPlan` have no serde derives.
- Invariant: `cum(a, q) == a` and `cum` never decreases, so every gross and tax step is non-negative, the result does not depend on how the quantity was split across refunds, and once a line is fully refunded the refunded gross, net and per-tax-id amounts equal the frozen quote to the exact minor unit. Net is derived, so a step's net can only go below zero when a portion's taxes round up past its gross by a minor unit, which needs taxes close to the whole portion gross.

## Serde wire format

Enabled via `feature = "serde"` (off by default). JSON representation of `Quote`:

```json
{
  "schema_version": 1,
  "currency": { "code": "EUR", "exponent": 2 },
  "rounding": "per_unit",
  "total": 10800,
  "net": 9409,
  "tax_total": 1391,
  "discount_total": 1200,
  "lines": [
    {
      "key": "tour-1",
      "quantity": 1,
      "total": 10800,
      "net": 9409,
      "tax_total": 1391,
      "discount_total": 1200,
      "discounts": [
        { "key": "partner-10", "amount": 1200 }
      ],
      "portions": [
        {
          "key": "standard",
          "charged_gross": 5400,
          "discount": 600,
          "net": 4500,
          "tax_total": 900,
          "taxes": [
            {
              "id": "vat_20",
              "policy": "split_bases",
              "rate": "0.2",
              "base": 5400,
              "method": "extract",
              "sequence": 1,
              "amount": 900,
              "label": "20% VAT"
            }
          ]
        },
        {
          "key": "reduced",
          "charged_gross": 5400,
          "discount": 600,
          "net": 4909,
          "tax_total": 491,
          "taxes": [
            {
              "id": "vat_10",
              "policy": "split_bases",
              "rate": "0.1",
              "base": 5400,
              "method": "extract",
              "sequence": 1,
              "amount": 491,
              "label": "10% VAT"
            }
          ]
        }
      ]
    }
  ]
}
```

Rules:
- All money fields serialize as plain `i64` minor units (never floats); `currency` appears once on `Quote` (and on standalone `Money` when serialized directly). The Rust accessors return `Money`; the wire format does not change.
- `Rate` serializes as a normalized decimal string.
- `Rounding`, `TaxMethod` and `TaxPolicyKind` serialize as snake_case strings (`"per_unit"`, `"extract"`, `"split_bases"`).
- `Quote`, `Money` and `Currency` reject unknown fields, including on every nested line, discount, portion and tax component of a quote, so an injected field such as `"hash"` fails to load.
- Deserializing `Quote` validates `schema_version == 1` and re-runs all mathematical invariants, returning a serde error on any tampering or mismatch.
- `QuoteLine`, `Portion`, `LineDiscount`, `TaxComponent` and `TaxSummary` implement `Serialize` only, in the shapes shown above without a currency. They carry the quote currency, which the wire format holds once on `Quote`, so they deserialize only as part of a `Quote`.
- Serde types: `Quote`, `TaxPolicyKind`, `TaxMethod`, `Rounding`, `QuoteChange`, `Money`, `Currency` and `Rate` both ways, plus `Serialize` for `QuoteLine`, `Portion`, `LineDiscount`, `TaxComponent` and `TaxSummary`. Pricing inputs (`Line`, `Discount`, `DiscountKind`, `DiscountTarget`, `TaxPolicy`, `TaxRule`, `SplitPortion`) and refund types have none.

## First consumer parity rules

The first consumer, a tour ticketing platform, prices tours with V1 today. In `Rounding::PerUnit`, `orderable` reproduces these rules cent for cent:

- A tour's gross unit price splits into VAT shares from the tour's configuration plus an untaxed rest (`price - sum(shares)`), modelled as `SplitBases` with extraction.
- A discounted split base shrinks each portion in proportion to `discounted / full`. Portion gross and discount are whole cents (the pre-tax portion allocation above); each seat's tax comes from the exact fraction `share * discounted_seat / full_seat`, rounded once per seat, as V1 does.
- Percent discounts apply per seat, and a seat price at an exact half cent rounds up (the discount rounds down). The consumer passes one winning discount: a partner discount replaces vouchers, never both.
- A per-seat deductible caps the discountable base (`discount_base_cap`), so the line cap is `cap * seats`.
- Group tours price one unit per slot whatever the seat count (`quantity = 1`).
- Invoice totals group taxes by tax id across lines (`Quote::tax_totals()`).

Intended differences, excluded from parity (see [decision 0004](../decisions/0004-discount-stacking-caps-and-rounding-scope.md)):

- `discount_base_cap` also caps fixed discounts. V1 ignored the cap there.
- Absolute vouchers are passed as `Fixed` discounts. V1 converted them to a percent (`discount / gross * 100`), which a finite `Rate` can't represent exactly, so results can differ from V1 by a minor unit per line.

## Test vectors

All amounts in EUR minor units (`exponent = 2`).

| Case | Input | Expected |
| --- | --- | --- |
| Inclusive 20% | `1 x 10000`, `Inclusive(20% extract)` | `total = 10000`, `tax = 1667`, `net = 8333` |
| Brazil original base | `1 x 10000`, `OriginalBase([9.25% percent, 5% percent])` | `taxes = [925, 500]`, `net = 8575` |
| Georgia seeded | `1 x 10000`, `OrderedRemaining([0% extract, 25% percent])` | `taxes = [0, 2500]`, `net = 7500` |
| Georgia V1 legacy | `1 x 10000`, `OrderedRemaining([10% extract, 25% percent])` | `taxes = [909, 2273]`, `net = 6818` |
| Split base | `1 x 12000`, `SplitBases(0, [6000 @ 20% extract, 6000 @ 10% extract])` | `taxes = [1000, 545]`, `net = 10455` |
| Split base, 10% off | Same, `10%` discount | `total = 10800`, portions `5400/600` and `5400/600`, `taxes = [900, 491]`, `net = 9409` |
| Rounding scope (tax) | `3 x 3`, `20% extract` | `PerUnit`: `tax = 3`; `PerLine`: `tax = 2` |
| Rounding scope (percent discount) | `3 x 3333`, `10%` off | `PerUnit`: `discount = 999`, `total = 9000`; `PerLine`: `discount = 1000`, `total = 8999` |
| Half-cent percent discount | `2 x 14405`, `20% extract`, `10%` off, `PerUnit` | `discount = 2880` (`1440` per seat), `total = 25930`, `tax = 4322` |
| Tour per seat | `2 x 12100`, `SplitBases(100 untaxed, [6000 @ 20%, 6000 @ 10%])`, `PerUnit` | `standard = 12000 (tax 2000)`, `reduced = 12000 (tax 1090)`, `untaxed = 200` |
| Deductible cap (percent) | `1 x 12000`, cap `10000`, `20%` off | `discount = 2000`, `total = 10000` |
| Deductible cap (fixed) | `1 x 12000`, cap `10000`, fixed `11000` off | `discount = 10000`, `total = 2000` (capped, fixing V1 bug) |
| Stacking + clipping | `a = 10000`, `b = 5000`, `PerLine`; `[fixed 3000 all, 10% a non-stack, 10% all stack, fixed 999999 b stack]` | `a` discounts `[2000, 800]` total `7200`; `b` discounts `[1000, 400, 3600]` total `0`; quote `7200` |
| Deterministic tie break | `c = 500`, `b = 500`, `a = 500`, fixed `2` off | `c = 0`, `b = 1`, `a = 1` (smaller key wins regardless of input order) |
| Per-unit uneven split | `3 x 1000` at `20% extract`, fixed `1` off, `PerUnit` | `charged = 2999`, `discount = 1`, `tax = 501` (units `999, 1000, 1000` each round to `167`) |
| Same-rate distinct IDs | `1 x 10000` (`id = "vat_a"`, 20%) + `1 x 10000` (`id = "vat_b"`, 20%) | `tax_totals()` returns two distinct rows, never merged |
