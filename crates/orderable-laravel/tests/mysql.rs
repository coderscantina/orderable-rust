//! The adapter on MySQL or MariaDB. Runs when `DATABASE_URL` is set at build
//! time, for example `mysql://root@127.0.0.1/orderable_test`; the user needs
//! permission to create databases for the per-test copies.

mod common;

use laravel::Application;

fn mysql() -> Application {
    common::configure().create()
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn a_webhook_pays_the_session(app: Application) {
    common::a_webhook_pays_the_session(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn a_duplicate_webhook_changes_nothing(app: Application) {
    common::a_duplicate_webhook_changes_nothing(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn an_ambiguous_refund_reconciles(app: Application) {
    common::an_ambiguous_refund_reconciles(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn a_late_payment_is_refunded_once(app: Application) {
    common::a_late_payment_is_refunded_once(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn expiry_waits_for_an_active_attempt(app: Application) {
    common::expiry_waits_for_an_active_attempt(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn an_ambiguous_start_is_sent_again(app: Application) {
    common::an_ambiguous_start_is_sent_again(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn an_authorization_is_captured(app: Application) {
    common::an_authorization_is_captured(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn an_authorization_is_voided(app: Application) {
    common::an_authorization_is_voided(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn a_failed_refund_is_retried(app: Application) {
    common::a_failed_refund_is_retried(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn a_requote_refunds_a_lower_total_and_records_a_higher_one(app: Application) {
    common::a_requote_refunds_a_lower_total_and_records_a_higher_one(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn a_requeued_start_keeps_its_outbox_row(app: Application) {
    common::a_requeued_start_keeps_its_outbox_row(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn an_unknown_operation_is_resolved_by_an_operator(app: Application) {
    common::an_unknown_operation_is_resolved_by_an_operator(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn a_stale_lookup_never_confirms_twice(app: Application) {
    common::a_stale_lookup_never_confirms_twice(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn an_abandoned_attempt_expires(app: Application) {
    common::an_abandoned_attempt_expires(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn the_return_route_is_rate_limited(app: Application) {
    common::the_return_route_is_rate_limited(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn capture_refuses_invalid_or_excess_amounts_without_claiming(app: Application) {
    common::capture_refuses_invalid_or_excess_amounts_without_claiming(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn retry_refund_refuses_when_a_succeeded_refund_is_uncounted(app: Application) {
    common::retry_refund_refuses_when_a_succeeded_refund_is_uncounted(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn customer_return_confirms_a_pending_attempt_and_rejects_mismatched_evidence(
    app: Application,
) {
    common::customer_return_confirms_a_pending_attempt_and_rejects_mismatched_evidence(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn unexpirable_paying_sessions_do_not_starve_expiry(app: Application) {
    common::unexpirable_paying_sessions_do_not_starve_expiry(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn unsettled_confirms_and_cancels_are_reported(app: Application) {
    common::unsettled_confirms_and_cancels_are_reported(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn an_old_authorization_is_voided(app: Application) {
    common::an_old_authorization_is_voided(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn an_old_authorization_already_captured_is_paid(app: Application) {
    common::an_old_authorization_already_captured_is_paid(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn an_authorized_session_is_cancelled_in_one_step(app: Application) {
    common::an_authorized_session_is_cancelled_in_one_step(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn a_failed_cancellation_void_is_retried(app: Application) {
    common::a_failed_cancellation_void_is_retried(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn a_cancellation_void_that_finds_a_capture_refunds_it(app: Application) {
    common::a_cancellation_void_that_finds_a_capture_refunds_it(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn an_old_authorization_the_provider_released_expires(app: Application) {
    common::an_old_authorization_the_provider_released_expires(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn authorization_expiry_does_not_void_a_newer_attempt(app: Application) {
    common::authorization_expiry_does_not_void_a_newer_attempt(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn failing_authorization_expiries_do_not_starve_later_ones(app: Application) {
    common::failing_authorization_expiries_do_not_starve_later_ones(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn an_old_authorization_captured_in_part_is_paid_once(app: Application) {
    common::an_old_authorization_captured_in_part_is_paid_once(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn a_cancellation_void_that_finds_a_partial_capture_refunds_what_was_captured(
    app: Application,
) {
    common::a_cancellation_void_that_finds_a_partial_capture_refunds_what_was_captured(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn a_staff_void_that_finds_a_capture_pays_the_session(app: Application) {
    common::a_staff_void_that_finds_a_capture_pays_the_session(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn reconcile_ends_a_failed_cancellation_the_provider_released(app: Application) {
    common::reconcile_ends_a_failed_cancellation_the_provider_released(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn reconcile_refunds_a_failed_cancellation_the_provider_captured(app: Application) {
    common::reconcile_refunds_a_failed_cancellation_the_provider_captured(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn reconcile_reports_a_failed_cancellation_still_open(app: Application) {
    common::reconcile_reports_a_failed_cancellation_still_open(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn a_payment_form_token_pays_the_next_attempt(app: Application) {
    common::a_payment_form_token_pays_the_next_attempt(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn a_payment_form_needs_a_quoted_session(app: Application) {
    common::a_payment_form_needs_a_quoted_session(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn a_wallet_session_token_pays_the_next_attempt(app: Application) {
    common::a_wallet_session_token_pays_the_next_attempt(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn a_webhook_confirms_an_approval_the_payer_never_returned_from(app: Application) {
    common::a_webhook_confirms_an_approval_the_payer_never_returned_from(app).await;
}

#[laravel::test(app = mysql)]
#[cfg_attr(
    not(orderable_database_url),
    ignore = "set DATABASE_URL to a MySQL database"
)]
async fn an_open_attempt_is_cancelled_so_the_cart_can_pay_another_way(app: Application) {
    common::an_open_attempt_is_cancelled_so_the_cart_can_pay_another_way(app).await;
}
