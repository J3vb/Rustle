//! A dialog or screen that is open: its view and the subscription to its events.
//! They are set and cleared together, so one cannot stay behind without the other.

use std::ops::Deref;

use gpui::{Entity, Subscription};

pub(crate) struct Open<T> {
    view: Entity<T>,
    _events: Subscription,
}

impl<T> Open<T> {
    pub(crate) fn new(view: Entity<T>, events: Subscription) -> Self {
        Self { view, _events: events }
    }

    /// The view without its subscription: its events no longer reach the window.
    pub(crate) fn into_view(self) -> Entity<T> {
        self.view
    }
}

impl<T> Deref for Open<T> {
    type Target = Entity<T>;

    fn deref(&self) -> &Entity<T> {
        &self.view
    }
}
