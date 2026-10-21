CREATE TABLE `message_recalls` (
	`message_id` integer NOT NULL,
	`kind` text NOT NULL,
	`ref_id` text NOT NULL,
	`line` text NOT NULL,
	PRIMARY KEY(`message_id`, `kind`, `ref_id`),
	FOREIGN KEY (`message_id`) REFERENCES `messages`(`id`) ON UPDATE no action ON DELETE cascade
);
--> statement-breakpoint
CREATE INDEX `message_recalls_ref_idx` ON `message_recalls` (`kind`,`ref_id`);