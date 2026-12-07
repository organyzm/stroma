-- One PostgreSQL server for the bench: one database per service. Synapse needs the C collation.
CREATE DATABASE synapse TEMPLATE template0 ENCODING 'UTF8' LC_COLLATE 'C' LC_CTYPE 'C';
CREATE DATABASE mas;
CREATE DATABASE openfga;
CREATE DATABASE stroma;
