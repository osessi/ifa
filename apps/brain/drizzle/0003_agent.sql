CREATE INDEX `conversations_last_at_idx` ON `conversations` (`last_at`);--> statement-breakpoint
CREATE INDEX `messages_conversation_idx` ON `messages` (`conversation_id`,`id`);