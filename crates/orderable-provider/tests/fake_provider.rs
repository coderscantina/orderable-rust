use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use orderable::lifecycle::{
    AttemptEffect, AttemptEvent, AttemptState, OperationEvent, OperationState, ProviderOutcome,
    transition_attempt, transition_operation,
};
use orderable_provider::*;

/// Runs a future that never waits, as the fake's futures are always ready.
fn ready<T>(future: impl Future<Output = T>) -> T {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("fake provider futures are always ready"),
    }
}

/// Settles every payment at once and answers every operation with `outcome`.
struct Fake {
    outcome: Result<OperationOutcome, ProviderError>,
}

impl Fake {
    fn evidence(expected: &ExpectedPayment, provider_ref: &str) -> VerifiedEvidence {
        VerifiedEvidence {
            amount: expected.amount,
            account: expected.account.clone(),
            reference: expected.reference.clone(),
            provider_tx_id: provider_ref.into(),
            outcome: ProviderOutcome::Paid,
        }
    }

    fn operation(&self) -> Result<OperationResult, ProviderError> {
        self.outcome.clone().map(|outcome| OperationResult {
            outcome,
            provider_op_ref: Some("op_ref".into()),
            amount: None,
        })
    }
}

impl Provider for Fake {
    fn id(&self) -> &str {
        "fake"
    }

    fn start<'a>(
        &'a self,
        request: &'a StartRequest,
    ) -> BoxFuture<'a, Result<Started, ProviderError>> {
        Box::pin(async move {
            Ok(Started {
                provider_ref: "pay_1".into(),
                next: NextAction::None,
                evidence: Some(Self::evidence(&request.expected, "pay_1")),
            })
        })
    }

    fn confirm<'a>(
        &'a self,
        request: &'a ConfirmRequest,
    ) -> BoxFuture<'a, Result<VerifiedEvidence, ProviderError>> {
        Box::pin(async move { Ok(Self::evidence(&request.expected, &request.provider_ref)) })
    }

    fn capture<'a>(
        &'a self,
        _: &'a CaptureRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>> {
        Box::pin(async move { self.operation() })
    }

    fn void<'a>(
        &'a self,
        _: &'a VoidRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>> {
        Box::pin(async move { self.operation() })
    }

    fn refund<'a>(
        &'a self,
        _: &'a RefundRequest,
    ) -> BoxFuture<'a, Result<OperationResult, ProviderError>> {
        Box::pin(async move { self.operation() })
    }

    fn cancel_start<'a>(
        &'a self,
        _: &'a CancelStartRequest,
    ) -> BoxFuture<'a, Result<(), ProviderError>> {
        Box::pin(async { Ok(()) })
    }

    fn lookup<'a>(
        &'a self,
        request: &'a LookupRequest,
    ) -> BoxFuture<'a, Result<Option<VerifiedEvidence>, ProviderError>> {
        Box::pin(async move {
            Ok(Some(Self::evidence(
                &request.expected,
                &request.provider_ref,
            )))
        })
    }

    fn lookup_operation<'a>(
        &'a self,
        _: &'a OperationLookup,
    ) -> BoxFuture<'a, Result<Option<OperationResult>, ProviderError>> {
        Box::pin(async move { self.operation().map(Some) })
    }

    fn verify_webhook<'a>(
        &'a self,
        _: &'a Webhook,
    ) -> BoxFuture<'a, Result<Option<WebhookRef>, ProviderError>> {
        Box::pin(async move { Err(ProviderError::InvalidWebhook) })
    }
}

fn expected() -> ExpectedPayment {
    ExpectedPayment {
        amount: Money::new(10_000, Currency::new("EUR", 2).unwrap()),
        account: "acct_1".into(),
        reference: "order-17".into(),
    }
}

#[test]
fn a_dyn_provider_drives_an_attempt_to_paid() {
    let provider: Box<dyn Provider> = Box::new(Fake {
        outcome: Ok(OperationOutcome::Succeeded),
    });
    let (state, effects) = AttemptState::start(AttemptMode::Immediate, expected()).unwrap();
    assert_eq!(effects, vec![AttemptEffect::StartProviderOperation]);

    let request = StartRequest {
        mode: AttemptMode::Immediate,
        expected: expected(),
        idempotency_key: "attempt-1".into(),
        return_url: "https://shop.test/return".into(),
        cancel_url: "https://shop.test/cancel".into(),
        description: None,
        payment_token: None,
    };
    let evidence = ready(provider.start(&request)).unwrap().evidence.unwrap();
    let (state, effects) =
        transition_attempt(&state, AttemptEvent::VerifiedOutcome(evidence)).unwrap();

    assert!(matches!(state, AttemptState::Paid { .. }));
    assert_eq!(effects, vec![AttemptEffect::FinalizeOrder]);
}

#[test]
fn operation_answers_map_to_operation_events() {
    let refund = RefundRequest {
        provider_tx_id: "pay_1".into(),
        amount: expected().amount,
        idempotency_key: "op_1".into(),
    };
    let cases = [
        (Ok(OperationOutcome::Succeeded), OperationState::Succeeded),
        (Ok(OperationOutcome::Pending), OperationState::Pending),
        (Ok(OperationOutcome::Failed), OperationState::Failed),
        (Err(ProviderError::Ambiguous), OperationState::Unknown),
        (
            Err(ProviderError::Declined {
                code: "card_declined".into(),
            }),
            OperationState::Failed,
        ),
    ];
    for (outcome, expected_state) in cases {
        let provider = Fake { outcome };
        let event = match ready(provider.refund(&refund)) {
            Ok(result) => result.outcome.send_event(),
            Err(error) => error.send_event().unwrap(),
        };
        let (state, _) = transition_operation(&OperationState::Sending, event).unwrap();
        assert_eq!(state, expected_state);
    }
    assert_eq!(
        ProviderError::NotSent.send_event(),
        Some(OperationEvent::NotSent)
    );
}

#[test]
fn a_provider_without_a_form_answers_none() {
    let provider: Box<dyn Provider> = Box::new(Fake {
        outcome: Ok(OperationOutcome::Succeeded),
    });
    let request = PaymentFormRequest {
        reference: "order-17".into(),
        language: None,
    };
    assert_eq!(ready(provider.payment_form(&request)), Ok(None));
}
