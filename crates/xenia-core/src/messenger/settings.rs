//! The app's settings that reach the core: notifications and receipts for every account, the
//! lists' query, and how the lists are organized.

use std::sync::{Arc, atomic::Ordering};

use tracing::warn;

use super::Messenger;
use crate::{
    error::{Result, XeniaError},
    ids::AccountId,
    lists::{ListQuery, ListState},
    notifications::NotificationContext,
    organize::{self, Category, OrganizeMode, OrganizeSettings, SuggestedCategory},
    runtime::run,
    sync::{MutexExt, RwLockExt},
};

#[uniffi::export]
impl Messenger {
    // MARK: This device

    /// What's on screen and how this device notifies, for deciding notifications.
    pub fn set_notification_context(&self, context: NotificationContext) {
        *self.settings.notification_context.locked() = context;
    }

    /// Whether reading a conversation tells the people in it. Off, Xenia still marks it read for
    /// my own devices only: Matrix sends a private read receipt and the fully-read marker; XMPP
    /// sends neither delivery receipts nor read markers, and keeps the read position in the
    /// account's private storage (XEP-0490), as it does with receipts on.
    pub fn set_send_read_receipts(&self, enabled: bool) {
        self.settings.public_receipts.store(enabled, Ordering::Relaxed);
        let engines = self.all_engines();
        crate::runtime::spawn(async move {
            futures_util::future::join_all(engines.iter().map(|e| e.receipts_changed(enabled))).await;
        });
    }

    /// Whether conversations show people joining, leaving and changing their names. Takes
    /// effect in conversations opened after the change.
    pub fn set_show_membership_changes(&self, show: bool) {
        self.settings.show_membership.store(show, Ordering::Relaxed);
    }

    // MARK: Lists

    /// The lists as last sent to `on_lists_changed`, for a window opening now.
    pub fn list_state(&self) -> ListState {
        self.lists.current().as_ref().clone()
    }

    /// Changes what the lists show (the filter, chats or rooms, the search text), working them
    /// out again in the core. Returns once the new lists have gone to `on_lists_changed`.
    pub async fn set_list_query(&self, query: ListQuery) {
        let lists = Arc::clone(&self.lists);
        run(async move { lists.set_query(query) }).await
    }

    // MARK: Organize

    /// How the lists are organized, and the categories.
    pub fn organize_settings(&self) -> OrganizeSettings {
        self.organize.locked().clone()
    }

    /// Work and Personal, offered while the person has no category yet; empty after.
    pub fn suggested_categories(&self) -> Vec<SuggestedCategory> {
        organize::suggestions(&self.organize.locked())
    }

    pub async fn set_organize_mode(self: Arc<Self>, mode: OrganizeMode) -> Result<OrganizeSettings> {
        self.change_organize(move |settings| {
            settings.mode = mode;
            Ok(())
        })
        .await
    }

    /// Adds a category at the end. Its ID is made here.
    pub async fn add_category(self: Arc<Self>, name: String, color: u32, symbol: String) -> Result<Category> {
        let category = OrganizeSettings::new_category(name.trim(), color, symbol.trim());
        let added = category.clone();
        let settings = self
            .change_organize(move |settings| {
                if settings.categories.len() >= organize::MAX_CATEGORIES {
                    return Err(XeniaError::generic("too many categories"));
                }
                settings.categories.push(added);
                Ok(())
            })
            .await?;
        settings.categories.into_iter().find(|c| c.id == category.id).ok_or(XeniaError::generic("an empty name"))
    }

    /// Renames, recolors or changes the symbol of a category.
    pub async fn update_category(self: Arc<Self>, category: Category) -> Result<OrganizeSettings> {
        self.change_organize(move |settings| {
            let existing = settings.categories.iter_mut().find(|c| c.id == category.id).ok_or(XeniaError::NotFound)?;
            *existing = category;
            Ok(())
        })
        .await
    }

    /// Removes a category; its accounts are in none after.
    pub async fn remove_category(self: Arc<Self>, category_id: String) -> Result<OrganizeSettings> {
        self.change_organize(move |settings| {
            settings.categories.retain(|c| c.id != category_id);
            Ok(())
        })
        .await
    }

    /// Puts the categories in this order. Ones left out keep their places after the ones named.
    pub async fn reorder_categories(self: Arc<Self>, category_ids: Vec<String>) -> Result<OrganizeSettings> {
        self.change_organize(move |settings| {
            let mut rest = std::mem::take(&mut settings.categories);
            for id in &category_ids {
                if let Some(index) = rest.iter().position(|c| c.id == *id) {
                    settings.categories.push(rest.remove(index));
                }
            }
            settings.categories.extend(rest);
            Ok(())
        })
        .await
    }

    /// Replaces the settings whole, as they came from another device (iCloud). Categories and
    /// mode only: which category each account is in stays this device's.
    pub async fn set_organize_settings(self: Arc<Self>, settings: OrganizeSettings) -> Result<OrganizeSettings> {
        self.change_organize(move |current| {
            *current = settings;
            Ok(())
        })
        .await
    }

    /// Puts an account in a category, or in none.
    pub async fn set_account_category(
        self: Arc<Self>,
        account_id: AccountId,
        category_id: Option<String>,
    ) -> Result<()> {
        if let Some(category) = &category_id
            && !self.organize.locked().has_category(category)
        {
            return Err(XeniaError::NotFound);
        }
        let me = Arc::clone(&self);
        run(async move {
            me.change_record(&account_id, |record| record.category_id = category_id)?;
            me.save_registry().await;
            me.relayout();
            me.publish_accounts();
            Ok(())
        })
        .await
    }
}

impl Messenger {
    /// Changes the organize settings, saves them, and clears categories that went from the
    /// accounts that were in them.
    async fn change_organize(
        self: &Arc<Self>,
        change: impl FnOnce(&mut OrganizeSettings) -> Result<()> + Send + 'static,
    ) -> Result<OrganizeSettings> {
        let me = Arc::clone(self);
        run(async move {
            let settings = {
                let mut current = me.organize.locked();
                let mut next = current.clone();
                change(&mut next)?;
                *current = next.normalized();
                current.clone()
            };
            let orphaned = {
                let mut slots = me.slots.write_now();
                let mut orphaned = false;
                for slot in slots.iter_mut() {
                    if slot.record.category_id.as_ref().is_some_and(|c| !settings.has_category(c)) {
                        slot.record.category_id = None;
                        orphaned = true;
                    }
                }
                orphaned
            };
            let data_dir = me.config.data_dir.clone();
            let saved = settings.clone();
            match tokio::task::spawn_blocking(move || organize::save(&data_dir, &saved)).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => warn!("Couldn't save the organize settings: {error}"),
                Err(error) => warn!("Couldn't save the organize settings: {error}"),
            }
            if orphaned {
                me.save_registry().await;
            }
            me.relayout();
            me.publish_accounts();
            Ok(settings)
        })
        .await
    }
}
